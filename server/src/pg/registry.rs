//! Open sessions by tab id, closed when their browser stops answering.

use super::{
    connect::ConnConfig,
    event::{FailKind, PgFail, Tx},
    exports::BEGIN_WITHIN,
    session::Session,
};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
    time::{Duration, Instant},
};
use tokio::{task::JoinHandle, time::timeout};

/// How long to wait before looking again whether a session with earlier settings is still in use.
const LOOK_AGAIN: Duration = Duration::from_millis(100);
/// How long a statement waits for the results of other tabs to close.
const RELEASE_LIMIT: Duration = Duration::from_secs(5);
/// How long whoever ends sessions waits for the statements that this stops.
pub const END_WITHIN: Duration = Duration::from_secs(1);
const CHANGED: &str =
    "The connection's settings were changed, so this tab's connection was closed.";
const CLOSED: &str = "This tab's connection was closed, so nothing was run.";
const DELETED: &str = "The connection was deleted, so nothing was run.";

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// How long an unused result may hold its cursor.
    pub cursor_idle: Duration,
    /// How long a session lives after its browser was last heard from.
    pub session_idle: Duration,
    /// How long the download of an export has to begin.
    pub export_begin: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            cursor_idle: Duration::from_secs(5 * 60),
            session_idle: Duration::from_secs(10 * 60),
            export_begin: BEGIN_WITHIN,
        }
    }
}

struct Entry {
    /// The id of the saved connection.
    connection: String,
    config: ConnConfig,
    /// Whether the connection has other settings now. The session closes when nothing uses it.
    outdated: bool,
    session: Arc<Session>,
    last_seen: Instant,
    /// The latest turn of the requests that got it.
    asked: Turn,
}

/// The place of a request among all that ask for a session, so that an earlier one cannot undo what
/// a later one has done.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Turn(u64);

impl Entry {
    fn is_for(&self, connection: &str, config: &ConnConfig) -> bool {
        self.connection == connection && self.config == *config
    }

    /// Whatever works with a session holds on to it. Only an export that was ordered does not yet.
    fn is_used(&self) -> bool {
        Arc::strong_count(&self.session) > 1 || self.session.has_exports()
    }

    /// Whether a transaction ends with it, or has ended with its connection and nobody was told.
    fn has_transaction(&self) -> bool {
        self.session.tx() != Tx::Auto || self.session.lost_transaction().is_some()
    }
}

#[derive(Default)]
struct Tabs {
    entries: HashMap<String, Entry>,
    /// Tabs that have no session any more, though the user did not end it.
    gone: HashMap<String, Gone>,
    /// Sessions whose tab got another one while something may still use them.
    left: Vec<Left>,
    /// The turns and times at which tabs were closed. Earlier requests must not open them again.
    closed: HashMap<String, (Turn, Instant)>,
    /// The newest turn.
    asked: Turn,
}

struct Left {
    tab: String,
    connection: String,
    session: Weak<Session>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Gone {
    /// An open transaction was rolled back, and nobody has been told.
    WithTransaction,
    /// The same, because the settings of the connection were changed.
    Changed,
    Quietly,
    /// The user knows.
    Told,
}

impl Tabs {
    /// Takes out the sessions that the condition chooses by their tab and connection.
    fn take(&mut self, chosen: impl Fn(&str, &str) -> bool) -> Vec<Arc<Session>> {
        let open = self.entries.extract_if(|tab, entry| chosen(tab, &entry.connection));
        let open = open.map(|(_, entry)| entry.session);
        let left = self.left.extract_if(.., |left| chosen(&left.tab, &left.connection));
        open.chain(left.filter_map(|left| left.session.upgrade())).collect()
    }

    fn turn(&mut self) -> Turn {
        self.asked.0 += 1;
        self.asked
    }

    fn next(
        &mut self,
        asked: Turn,
        tab: &str,
        connection: &str,
        config: &ConnConfig,
    ) -> Result<Next, PgFail> {
        if self.closed.get(tab).is_some_and(|(closed, _)| *closed > asked) {
            return Err(PgFail::new(FailKind::Connection, CLOSED));
        }
        // A later request knows better where the tab belongs, and may have begun a transaction.
        let is_late = |entry: &Entry| entry.asked > asked && !entry.is_for(connection, config);
        if self.entries.get(tab).is_some_and(is_late) {
            let message = "This tab got another connection meanwhile, so nothing was run.";
            return Err(PgFail::new(FailKind::Connection, message));
        }
        // Says once that a transaction was lost. The next statement was perhaps meant for it, so
        // that must not run on a new connection unless the user allows it.
        let gone = &mut self.gone;
        let gone_before = gone.remove(tab);
        let mut lost = |reason: PgFail| {
            gone.insert(tab.to_owned(), Gone::Told);
            Err(reason)
        };
        if let Some(how) = gone_before {
            let message = "This tab was out of contact for too long, so its connection was closed.";
            return match how {
                Gone::WithTransaction => lost(PgFail::new(FailKind::Connection, message)),
                Gone::Changed => lost(PgFail::new(FailKind::Connection, CHANGED)),
                _ => Ok(Next::Open(Some(how))),
            };
        }
        let Some(entry) = self.entries.get_mut(tab) else {
            return Ok(Next::Open(None));
        };
        entry.last_seen = Instant::now();
        // Another connection may have the same settings. It is changed and deleted by itself.
        if !entry.is_for(connection, config) {
            // What was lost before does not matter to another connection.
            let lost_transaction = match entry.connection == connection {
                true => entry.has_transaction(),
                false => entry.session.tx() != Tx::Auto,
            };
            self.left.retain(|left| left.session.strong_count() > 0);
            self.left.push(Left {
                tab: tab.to_owned(),
                connection: entry.connection.clone(),
                session: Arc::downgrade(&entry.session),
            });
            self.entries.remove(tab);
            return match lost_transaction {
                true => lost(PgFail::new(FailKind::Connection, CHANGED)),
                false => Ok(Next::Open(Some(Gone::Quietly))),
            };
        }
        if !entry.session.is_lost() {
            // Its transaction may be of this request from now on.
            entry.asked = entry.asked.max(asked);
            return Ok(Next::Session(entry.session.clone()));
        }
        let lost_transaction = entry.session.lost_transaction();
        self.entries.remove(tab);
        match lost_transaction {
            Some(reason) => lost(reason),
            None => Ok(Next::Open(Some(Gone::Quietly))),
        }
    }
}

type Entries = Mutex<Tabs>;

/// Ends them all together, and returns what waits for that. Each goes on by itself when nobody
/// waits, because its server may not answer.
fn end(sessions: Vec<Arc<Session>>, why: &'static str) -> impl Future<Output = ()> + Send {
    let ending: Vec<_> = sessions.into_iter().map(|s| tokio::spawn(s.end(why))).collect();
    async {
        for one in ending {
            let _ = one.await;
        }
    }
}

/// What a tab's next statement should use.
enum Next {
    Session(Arc<Session>),
    /// Open a session, in place of an earlier one if that is gone.
    Open(Option<Gone>),
}

pub struct Registry {
    entries: Arc<Entries>,
    export_begin: Duration,
}

impl Registry {
    /// Must be called inside a Tokio runtime.
    pub fn new(limits: Limits) -> Registry {
        let entries = Arc::new(Entries::default());
        tokio::spawn(clean_up(Arc::downgrade(&entries), limits));
        Registry { entries, export_begin: limits.export_begin }
    }

    /// Returns the tab's session, opening one when it has none, lost it, or changed connection.
    ///
    /// Fails once when an open transaction was lost, so that its loss cannot go unnoticed.
    pub async fn get_or_open(
        &self,
        tab: &str,
        connection: &str,
        config: &ConnConfig,
    ) -> Result<Arc<Session>, PgFail> {
        self.reopen(self.ask(), tab, connection, config, true).await
    }

    /// The turn of a request that will ask for a session. To be taken before it reads the settings,
    /// because they can change until it asks.
    pub fn ask(&self) -> Turn {
        lock(&self.entries).turn()
    }

    /// Like [`Registry::get_or_open`], but opens a lost session again only when `allowed`.
    pub async fn reopen(
        &self,
        asked: Turn,
        tab: &str,
        connection: &str,
        config: &ConnConfig,
        allowed: bool,
    ) -> Result<Arc<Session>, PgFail> {
        let next = lock(&self.entries).next(asked, tab, connection, config)?;
        let gone = match next {
            Next::Session(session) => return Ok(session),
            Next::Open(gone) => gone,
        };
        if let Some(gone) = gone.filter(|_| !allowed) {
            // Asking again must not open it either.
            lock(&self.entries).gone.insert(tab.to_owned(), gone);
            let message = "This tab's connection was closed. Reconnect to go on.";
            return Err(PgFail::new(FailKind::Connection, message));
        }
        let mut opened = Session::open(config).await?;
        opened.begin_exports_within(self.export_begin);
        let opened = Arc::new(opened);
        opened.set_reopened(gone == Some(Gone::Quietly));
        let mut tabs = lock(&self.entries);
        // Another request may have opened the same meanwhile. Keep the first.
        if let Next::Session(session) = tabs.next(asked, tab, connection, config)? {
            return Ok(session);
        }
        let entry = Entry {
            connection: connection.to_owned(),
            config: config.clone(),
            outdated: false,
            session: opened.clone(),
            last_seen: Instant::now(),
            asked,
        };
        tabs.entries.insert(tab.to_owned(), entry);
        Ok(opened)
    }

    pub fn get(&self, tab: &str) -> Option<Arc<Session>> {
        let mut tabs = lock(&self.entries);
        let entry = tabs.entries.get_mut(tab)?;
        entry.last_seen = Instant::now();
        Some(entry.session.clone())
    }

    pub fn ping(&self, tabs: &[String]) {
        let mut open = lock(&self.entries);
        for tab in tabs {
            if let Some(entry) = open.entries.get_mut(tab) {
                entry.last_seen = Instant::now();
            }
        }
    }

    /// Ends the tab's session. Postgres rolls back any open transaction.
    pub async fn close(&self, tab: &str) {
        let sessions = {
            let mut tabs = lock(&self.entries);
            tabs.gone.remove(tab);
            let turn = tabs.turn();
            tabs.closed.insert(tab.to_owned(), (turn, Instant::now()));
            tabs.take(|id, _| id == tab)
        };
        let _ = timeout(END_WITHIN, end(sessions, CLOSED)).await;
    }

    /// Ends every session of a connection that was deleted, and returns what waits until all have
    /// ended. They end when nobody waits, too.
    ///
    /// Must be called inside a Tokio runtime.
    pub fn close_all(&self, connection: &str) -> impl Future<Output = ()> + Send + use<> {
        let sessions = lock(&self.entries).take(|_, of| of == connection);
        end(sessions, DELETED)
    }

    /// Closes the sessions that were opened with other settings than the connection has now, each as
    /// soon as nothing uses it. `None` means that nobody can connect with the settings it has.
    ///
    /// Must be called inside a Tokio runtime, and while nobody can change the connection.
    pub fn follow(&self, connection: &str, config: Option<&ConnConfig>) {
        let mut found = false;
        for entry in lock(&self.entries).entries.values_mut() {
            if entry.connection == connection {
                let outdated = Some(&entry.config) != config;
                found |= outdated && !entry.outdated;
                entry.outdated = outdated;
            }
        }
        if found {
            tokio::spawn(close_outdated(Arc::downgrade(&self.entries)));
        }
    }

    /// Closes the results that other tabs of this connection hold open but are not reading.
    /// Their transactions would make a schema change wait.
    pub async fn release_results(&self, tab: &str, config: &ConnConfig) {
        let others: Vec<Arc<Session>> = {
            let tabs = lock(&self.entries);
            let others = tabs.entries.iter().filter(|(id, e)| *id != tab && e.config == *config);
            others.map(|(_, entry)| entry.session.clone()).collect()
        };
        // Each by itself, so that one without an answer keeps none of the others. They go on when
        // nobody waits any more, because a result must not be left half closed.
        let closing: Vec<_> = others.into_iter().map(|s| close_cursor(s, Duration::ZERO)).collect();
        let closed = async {
            for one in closing {
                let _ = one.await;
            }
        };
        let _ = timeout(RELEASE_LIMIT, closed).await;
    }
}

/// Closes a result that has not been used for `limit`, by itself, because the server may not answer.
fn close_cursor(session: Arc<Session>, limit: Duration) -> JoinHandle<()> {
    tokio::spawn(async move { session.close_idle_cursor(limit).await })
}

fn lock(entries: &Entries) -> MutexGuard<'_, Tabs> {
    entries.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Runs until no session is outdated any more.
async fn close_outdated(entries: Weak<Entries>) {
    loop {
        let mut wait = false;
        {
            let Some(entries) = entries.upgrade() else { return };
            let mut tabs = lock(&entries);
            let Tabs { entries, gone, .. } = &mut *tabs;
            entries.retain(|tab, entry| {
                if !entry.outdated {
                    return true;
                }
                // Nobody can begin to use it meanwhile, because that takes the same lock.
                if entry.is_used() {
                    wait = true;
                    return true;
                }
                let how = if entry.has_transaction() { Gone::Changed } else { Gone::Quietly };
                gone.insert(tab.clone(), how);
                close_cursor(entry.session.clone(), Duration::ZERO);
                false
            });
        }
        if !wait {
            return;
        }
        tokio::time::sleep(LOOK_AGAIN).await;
    }
}

/// Runs until the registry is dropped.
async fn clean_up(entries: Weak<Entries>, limits: Limits) {
    let shortest = limits.cursor_idle.min(limits.session_idle);
    let mut timer = tokio::time::interval((shortest / 4).min(Duration::from_secs(15)));
    loop {
        timer.tick().await;
        let Some(entries) = entries.upgrade() else { return };
        let mut tabs = lock(&entries);
        let Tabs { entries, gone, closed, .. } = &mut *tabs;
        // No request lasts that long between the settings and its session.
        closed.retain(|_, (_, at)| at.elapsed() < limits.session_idle);
        entries.retain(|tab, entry| {
            let keep = entry.last_seen.elapsed() < limits.session_idle || entry.session.is_busy();
            if !keep {
                let how = match entry.has_transaction() {
                    true => Gone::WithTransaction,
                    false => Gone::Quietly,
                };
                gone.insert(tab.clone(), how);
            }
            let limit = if keep { limits.cursor_idle } else { Duration::ZERO };
            close_cursor(entry.session.clone(), limit);
            keep
        });
    }
}
