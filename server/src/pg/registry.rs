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
    config: ConnConfig,
    session: Arc<Session>,
    last_seen: Instant,
}

#[derive(Default)]
struct Tabs {
    entries: HashMap<String, Entry>,
    /// Tabs that have no session any more, though the user did not end it.
    gone: HashMap<String, Gone>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Gone {
    /// An open transaction was rolled back, and nobody has been told.
    WithTransaction,
    Quietly,
    /// The user knows.
    Told,
}

type Entries = Mutex<Tabs>;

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
        config: &ConnConfig,
    ) -> Result<Arc<Session>, PgFail> {
        self.reopen(tab, config, true).await
    }

    /// Like [`Registry::get_or_open`], but opens a lost session again only when `allowed`.
    pub async fn reopen(
        &self,
        tab: &str,
        config: &ConnConfig,
        allowed: bool,
    ) -> Result<Arc<Session>, PgFail> {
        let gone = match self.next(tab, config)? {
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
        // Another request may have opened one meanwhile. Keep the first.
        if let Next::Session(session) = self.next(tab, config)? {
            return Ok(session);
        }
        let entry =
            Entry { config: config.clone(), session: opened.clone(), last_seen: Instant::now() };
        lock(&self.entries).entries.insert(tab.to_owned(), entry);
        Ok(opened)
    }

    fn next(&self, tab: &str, config: &ConnConfig) -> Result<Next, PgFail> {
        let mut tabs = lock(&self.entries);
        let tabs = &mut *tabs;
        // Says once that a transaction was lost. The next statement was perhaps meant for it, so
        // that must not run on a new connection unless the user allows it.
        let gone = &mut tabs.gone;
        let gone_before = gone.remove(tab);
        let mut lost = |reason: PgFail| {
            gone.insert(tab.to_owned(), Gone::Told);
            Err(reason)
        };
        if let Some(how) = gone_before {
            let message = "This tab was out of contact for too long, so its connection was closed.";
            return match how {
                Gone::WithTransaction => lost(PgFail::new(FailKind::Connection, message)),
                _ => Ok(Next::Open(Some(how))),
            };
        }
        let Some(entry) = tabs.entries.get_mut(tab) else {
            return Ok(Next::Open(None));
        };
        entry.last_seen = Instant::now();
        if entry.config != *config {
            let lost_transaction = entry.session.tx() != Tx::Auto;
            tabs.entries.remove(tab);
            let message = "The connection's settings were changed, so this tab's connection was \
                           closed.";
            return match lost_transaction {
                true => lost(PgFail::new(FailKind::Connection, message)),
                false => Ok(Next::Open(Some(Gone::Quietly))),
            };
        }
        if !entry.session.is_lost() {
            return Ok(Next::Session(entry.session.clone()));
        }
        let lost_transaction = entry.session.lost_transaction();
        tabs.entries.remove(tab);
        match lost_transaction {
            Some(reason) => lost(reason),
            None => Ok(Next::Open(Some(Gone::Quietly))),
        }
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
        let entry = {
            let mut tabs = lock(&self.entries);
            tabs.gone.remove(tab);
            tabs.entries.remove(tab)
        };
        if let Some(entry) = entry {
            let _ = entry.session.cancel().await;
            // Commits what a query may have changed in ways that were not foreseen.
            entry.session.close_idle_cursor(Duration::ZERO).await;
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
        for session in others {
            session.close_idle_cursor(Duration::ZERO).await;
        }
    }
}

fn lock(entries: &Entries) -> MutexGuard<'_, Tabs> {
    entries.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Runs until the registry is dropped.
async fn clean_up(entries: Weak<Entries>, limits: Limits) {
    let shortest = limits.cursor_idle.min(limits.session_idle);
    let mut timer = tokio::time::interval((shortest / 4).min(Duration::from_secs(15)));
    loop {
        timer.tick().await;
        let Some(entries) = entries.upgrade() else { return };
        let mut ended = Vec::new();
        let sessions: Vec<Arc<Session>> = {
            let mut tabs = lock(&entries);
            let Tabs { entries, gone } = &mut *tabs;
            entries.retain(|tab, entry| {
                let keep =
                    entry.last_seen.elapsed() < limits.session_idle || entry.session.is_busy();
                if !keep {
                    let how = match entry.session.tx() {
                        Tx::Auto => Gone::Quietly,
                        _ => Gone::WithTransaction,
                    };
                    gone.insert(tab.clone(), how);
                    ended.push(entry.session.clone());
                }
                keep
            });
            entries.values().map(|entry| entry.session.clone()).collect()
        };
        for session in ended {
            session.close_idle_cursor(Duration::ZERO).await;
        }
        for session in sessions {
            session.close_idle_cursor(limits.cursor_idle).await;
        }
    }
}
