//! One tab's Postgres connection.
//!
//! Large results stay in Postgres behind a `SCROLL` cursor and are read a page at a time.

use super::{
    connect::{ConnConfig, Connected, Line},
    edit::{ApplyFail, EditSql},
    event::{
        Cell, ColumnInfo, Depends, End, Event, FailKind, Fill, LONG_VALUES, PgFail, Styles, Tx,
        TypeParts, char_position, holds_dates, unexplained,
    },
    export::Encoder,
    exports::{BEGIN_WITHIN, Download, Exported, Exports, NotBegun, Order},
    refine::Refinement,
    requests::{Doubt, Request, Requests},
};
use crate::sql::{self, Kind, Statement};
use futures_util::StreamExt;
use serde::Deserialize;
use std::{
    future::pending,
    pin::pin,
    sync::{
        Arc, Mutex as SyncMutex, OnceLock, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::{Mutex, MutexGuard, mpsc, watch};
use tokio_postgres::{
    Client, Column, Row, SimpleQueryMessage, SimpleQueryRow, SimpleQueryStream, error::SqlState,
    types::Type,
};

pub const PAGE: u64 = 500;
/// Postgres finishes a whole `FETCH` before sending any of it. Reading a page in growing steps
/// shows the first rows of a slow query early.
const PAGE_STEPS: [u64; 3] = [10, 90, 400];
/// Rows an export asks for at a time, and the size of the parts it sends.
const EXPORT_BATCH: u64 = 2000;
const EXPORT_PART: usize = 64 * 1024;
const DIRECT_LIMIT: u64 = 10_000;
/// The most values and bytes that are read in full at once. The browser holds both.
const FULL_VALUES: usize = 500;
const FULL_BYTES: usize = 10 * 1024 * 1024;
/// How long a statement gets to stop before it is asked again.
const CANCEL_AGAIN: Duration = Duration::from_secs(1);
const CURSOR: &str = "rustgres_c";
const DOWNLOAD_STOPPED: &str = "The download was stopped.";
const EXPORT_CANCELLED: &str = "The export was cancelled.";
/// A savepoint around the work of sorting or filtering, which must not cost the user a transaction.
const REFINE: &str = "rustgres_r";

/// Volatile functions that change nothing. Their rows can be worked out as they are needed.
const HARMLESS: &str = "'{random,random_normal,gen_random_uuid,uuidv4,uuidv7,clock_timestamp,
    timeofday,pg_sleep,pg_sleep_for,pg_sleep_until}'";

/// What a plan shows instead of the names of volatile functions: the user's operators, and the types
/// that the user's casts lead to. Postgres has no such operators and casts of its own.
///
/// A plan does not show an implicit cast that is a whole output column, nor the operator that
/// `NULLIF`, `IS DISTINCT FROM` and `CASE x WHEN` compare with.
///
/// This is asked for every query. Joins would take Postgres twice as long to plan.
const UNNAMED: &str = "
    SELECT oprname::text FROM pg_catalog.pg_operator WHERE oid >= 16384
        AND (SELECT provolatile FROM pg_catalog.pg_proc f WHERE f.oid = oprcode) = 'v'
    UNION ALL
    SELECT pg_catalog.format_type(casttarget, NULL) FROM pg_catalog.pg_cast WHERE oid >= 16384
        AND (SELECT provolatile FROM pg_catalog.pg_proc f WHERE f.oid = castfunc) = 'v'";

/// All types that a type consists of. Before Postgres 14 there is no `rngmultitypid`, and a query
/// that names it would fail the user's transaction.
const PARTS: &str = "WITH RECURSIVE part(id) AS (
    SELECT $1::pg_catalog.oid
    UNION
    SELECT next.id FROM part CROSS JOIN LATERAL (
        SELECT typelem FROM pg_catalog.pg_type WHERE oid = part.id AND typelem <> 0
        UNION ALL
        SELECT typbasetype FROM pg_catalog.pg_type WHERE oid = part.id AND typbasetype <> 0
        UNION ALL
        SELECT atttypid FROM pg_catalog.pg_type t
            JOIN pg_catalog.pg_attribute a ON a.attrelid = t.typrelid
            WHERE t.oid = part.id AND attnum > 0 AND NOT attisdropped
        UNION ALL
        SELECT rngsubtype FROM pg_catalog.pg_range r WHERE rngtypid = part.id
            OR pg_catalog.to_jsonb(r) ->> 'rngmultitypid' = part.id::text
    ) next(id)
) SELECT id FROM part";

/// `DEALLOCATE ALL`, sparing the statements the client library prepared for itself.
const DEALLOCATE_ALL: &str = "DO $$ DECLARE s text; BEGIN
    FOR s IN SELECT name FROM pg_catalog.pg_prepared_statements WHERE from_sql LOOP
        EXECUTE pg_catalog.format('DEALLOCATE %I', s);
    END LOOP;
END $$";

/// The rest of `DISCARD ALL`, as the Postgres manual defines it.
const DISCARD_REST: &str = "CLOSE ALL; SET SESSION AUTHORIZATION DEFAULT; RESET ALL; UNLISTEN *;
    SELECT pg_catalog.pg_advisory_unlock_all(); DISCARD PLANS; DISCARD TEMP; DISCARD SEQUENCES";

/// Result ids are never reused, so an old id cannot match a newer result.
static NEXT_RESULT: AtomicU64 = AtomicU64::new(1);

/// What the browser chooses for each run.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Options {
    /// The most rows a query returns. Statements that change data are never cut short.
    pub row_limit: Option<u64>,
    /// The longest one statement may take.
    pub timeout_ms: Option<u64>,
    /// When false, statements run in a transaction that stays open until the user ends it.
    pub autocommit: bool,
    /// Whether a lost connection may be opened again.
    pub reconnect: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options { row_limit: None, timeout_ms: None, autocommit: true, reconnect: true }
    }
}

/// Values of one row that are wanted in full. Rows and columns count from 0.
#[derive(Debug, Clone, Deserialize)]
pub struct RowCells {
    pub row: u64,
    pub columns: Vec<usize>,
}

/// Why Rustgres told Postgres to stop a statement.
#[derive(Clone, Copy)]
enum Stopped {
    ByUser,
    AfterMs(u64),
    /// The browser does not wait for the file any more.
    HungUp,
}

type Out = mpsc::Sender<Event>;
/// Parts of an exported file.
pub type Parts = mpsc::Sender<Vec<u8>>;

/// Why work stopped early.
enum Stop {
    /// The browser went away.
    Closed,
    Fail(PgFail),
}

impl From<PgFail> for Stop {
    fn from(fail: PgFail) -> Self {
        Stop::Fail(fail)
    }
}

pub struct Session {
    /// Use `client()`, or a request to stop that is late can stop what is sent.
    unguarded: Client,
    line: Line,
    requests: Requests,
    lost: Arc<SyncMutex<Option<PgFail>>>,
    styles: Arc<SyncMutex<Styles>>,
    tx: SyncMutex<Tx>,
    reopened: AtomicBool,
    /// Tells a cancel from a timeout, which Postgres reports alike.
    stopped: watch::Sender<Option<Stopped>>,
    /// Whether the session only closes a result that nobody uses, which is no work of the user.
    tidying: AtomicBool,
    /// Changes when the user cancels meanwhile, which can only mean what waits for its turn.
    cancels: watch::Sender<()>,
    /// Whether nothing may be stopped now: Postgres has done what an export asked for, or the open
    /// result is being closed.
    postgres_done: AtomicBool,
    exports: Exports,
    /// Why nothing may begin on it any more.
    ended: OnceLock<&'static str>,
    state: Mutex<State>,
}

struct State {
    cursor: Option<Cursor>,
    notices: mpsc::Receiver<Event>,
    /// How many of the last columns the running query adds for Rustgres's own use.
    hidden: usize,
    /// What fills its other columns, in their order. Empty when that is not known.
    fills: Vec<Option<Fill>>,
    /// Asked for once, as the client library does with the types that it can explain.
    parts: TypeParts,
    options: Options,
}

impl State {
    /// Counts the open result's idle time from now, when work on it ends.
    fn touch(&mut self) {
        if let Some(cursor) = &mut self.cursor {
            cursor.last_used = Instant::now();
        }
    }
}

struct Cursor {
    /// Absent when no more rows can be asked for.
    result_id: Option<u64>,
    last_used: Instant,
    holder: Holder,
    /// What an export contains. Rows may have further columns, which it leaves out.
    columns: Vec<ColumnInfo>,
    /// Which of its columns have floats.
    floats: Vec<bool>,
}

/// What keeps a cursor open.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Holder {
    /// A transaction that Rustgres opened.
    Rustgres,
    /// The user's transaction.
    User,
    /// Nothing: its rows are complete, and what the query changed is committed.
    Complete,
}

impl Session {
    pub async fn open(config: &ConnConfig) -> Result<Session, PgFail> {
        let Connected { client, canceller, notices, lost, styles, line } = config.connect().await?;
        Ok(Session {
            unguarded: client,
            requests: Requests::new(canceller, line.clone()),
            line,
            lost,
            styles,
            tx: SyncMutex::new(Tx::Auto),
            reopened: AtomicBool::new(false),
            stopped: watch::Sender::new(None),
            tidying: AtomicBool::new(false),
            cancels: watch::Sender::new(()),
            postgres_done: AtomicBool::new(false),
            exports: Exports::new(BEGIN_WITHIN),
            ended: OnceLock::new(),
            state: Mutex::new(State {
                cursor: None,
                notices,
                hidden: 0,
                fills: Vec::new(),
                parts: TypeParts::default(),
                options: Options::default(),
            }),
        })
    }

    pub fn is_lost(&self) -> bool {
        self.unguarded.is_closed()
    }

    /// Marks a session that replaces one the tab lost, which the next run mentions.
    pub fn set_reopened(&self, reopened: bool) {
        self.reopened.store(reopened, Ordering::Relaxed);
    }

    /// Sets how long a download has to begin.
    pub fn begin_exports_within(&mut self, limit: Duration) {
        self.exports = Exports::new(limit);
    }

    /// Why the connection ended, if that ended a transaction and nobody has been told.
    pub fn lost_transaction(&self) -> Option<PgFail> {
        let tx = *self.tx.lock().unwrap_or_else(PoisonError::into_inner);
        if !self.is_lost() || tx == Tx::Auto {
            return None;
        }
        let reason = self.lost.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let unknown = || PgFail::new(FailKind::Connection, "The connection was lost.");
        Some(PgFail { kind: FailKind::Connection, ..reason.unwrap_or_else(unknown) })
    }

    /// The connection, as soon as no request to stop can arrive any more that began before.
    async fn client(&self) -> &Client {
        self.requests.settled().await;
        &self.unguarded
    }

    /// Waits until no earlier request to stop can reach what comes next, before anything of that
    /// has begun. Fails when it is stopped itself meanwhile, and when Postgres does not confirm
    /// that it got a request. May be dropped.
    async fn ready(&self, state: &mut State) -> Result<(), PgFail> {
        // That limit was for the statement before this one.
        self.stopped.send_if_modified(|why| {
            let is_over = matches!(why, Some(Stopped::AfterMs(_)));
            is_over && why.take().is_some()
        });
        let mut stopped = self.stopped.subscribe();
        tokio::select! {
            () = self.requests.settled() => {}
            _ = stopped.wait_for(Option::is_some) => {}
        }
        self.not_stopped()?;
        // Then it is not stopped any more, and fails with the reason.
        if self.is_lost() {
            return Ok(());
        }
        let has_tx = self.tx() != Tx::Auto;
        match self.requests.doubt() {
            None => Ok(()),
            Some(Doubt::ForNow) if has_tx => Err(rejected(
                "Postgres has not confirmed yet that it got the request to stop, which could still \
                 stop this statement. The transaction is still open. Try again in a moment, or \
                 roll back to give it up.",
            )),
            // Waiting would not help, and refusing would lose the transaction for certain. If the
            // request does arrive, the statement that it stops says so.
            Some(Doubt::ForEver) if has_tx => Ok(()),
            Some(_) => Err(self.give_up(state).await),
        }
    }

    /// Fails when the work has been told to stop.
    fn not_stopped(&self) -> Result<(), PgFail> {
        match *self.stopped.borrow() {
            Some(Stopped::AfterMs(ms)) => Err(PgFail::new(FailKind::Sql, too_long(ms))),
            Some(_) => Err(not_run()),
            None => Ok(()),
        }
    }

    /// Belongs right before each statement of the user, after all that is sent before it. A request
    /// to stop may have found Postgres with nothing to do, and then nothing else stops the work.
    async fn still_wanted(&self) -> Result<(), PgFail> {
        self.requests.settled().await;
        self.not_stopped()
    }

    /// The same for a run, which nobody wants any more either when the browser has gone.
    async fn still_wanted_by(&self, out: &Out) -> Result<(), Stop> {
        self.still_wanted().await?;
        if out.is_closed() { Err(Stop::Closed) } else { Ok(()) }
    }

    /// Closes a connection that could still get a request to stop, and returns what to say.
    async fn give_up(&self, state: &mut State) -> PgFail {
        let open = state.cursor.take().is_some_and(|cursor| cursor.result_id.is_some());
        let too = match (self.tx() != Tx::Auto, open) {
            (true, _) => ", which rolled the transaction back",
            (false, true) => ", and its open result with it",
            (false, false) => "",
        };
        self.set_tx(Tx::Auto);
        let message = format!(
            "Postgres did not confirm that it got the request to stop. It could still stop a later \
             statement, so this tab's connection was closed{too}. Try again to get a new one."
        );
        let fail = PgFail::new(FailKind::Connection, message);
        self.line.close(fail.clone()).await;
        fail
    }

    fn styles(&self) -> Styles {
        self.styles.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub fn is_busy(&self) -> bool {
        self.state.try_lock().is_err()
    }

    pub fn tx(&self) -> Tx {
        if self.is_lost() {
            return Tx::Auto;
        }
        *self.tx.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set_tx(&self, tx: Tx) {
        *self.tx.lock().unwrap_or_else(PoisonError::into_inner) = tx;
    }

    /// Runs statements in order and stops at the first failure.
    pub async fn run(&self, script: &str, options: Options, out: Out) {
        self.run_after(async {}, script, options, out).await;
    }

    /// Like [`Session::run`], but waits for `first` before it. That is a part of the run, so a stop
    /// ends it, and then no statement is sent. May drop `first`.
    pub async fn run_after(
        &self,
        first: impl Future<Output = ()>,
        script: &str,
        options: Options,
        out: Out,
    ) {
        let statements = sql::split(script);
        let Some(mut state) = self.start_for(statements.first(), &out).await else { return };
        let state = &mut *state;
        // Postgres does nothing for this tab yet, so it needs no request to stop.
        self.postgres_done.store(true, Ordering::SeqCst);
        tokio::select! {
            () = first => {}
            () = self.cancelled() => {}
            () = out.closed() => {}
        }
        self.postgres_done.store(false, Ordering::SeqCst);
        if let Err(fail) = self.not_ended() {
            return self.end_unrun(None, fail, &out).await;
        }
        self.work(state, &statements, options, &out).await;
        self.tell_tx(&out).await;
    }

    /// Runs one query as it is. Text that holds several statements is refused, not split.
    /// The last `hidden` columns are for Rustgres's own use, so exports leave them out. `fills`
    /// tells what fills the others.
    pub async fn browse(&self, query: String, hidden: usize, fills: Vec<Option<Fill>>, out: Out) {
        let end = query.encode_utf16().count();
        let statement = Statement { text: query, start: 0, end, kind: Kind::Cursor };
        let Some(mut state) = self.start_for(Some(&statement), &out).await else { return };
        let state = &mut *state;
        state.hidden = hidden;
        state.fills = fills;
        self.work(state, &[statement], Options::default(), &out).await;
        state.hidden = 0;
        state.fills.clear();
        self.tell_tx(&out).await;
    }

    /// Runs one query again, sorted and filtered. Refuses anything that may change data.
    pub async fn refine(&self, statement: &str, how: Refinement, options: Options, out: Out) {
        let Some(mut state) = self.start_for(None, &out).await else { return };
        let state = &mut *state;
        let ready = tokio::select! {
            ready = self.limited(options.timeout_ms, self.ready(state)) => ready,
            () = out.closed() => return,
        };
        let refined = match ready {
            Ok(()) => self.refined(state, statement, &how).await,
            Err(fail) => Err(fail),
        };
        match refined {
            Ok(query) => {
                let end = query.encode_utf16().count();
                let statement = Statement { text: query, start: 0, end, kind: Kind::Cursor };
                self.guarded(state, statement, options, &out).await;
            }
            Err(error) => {
                if error.kind == FailKind::Connection {
                    self.set_tx(Tx::Auto);
                }
                let _ = out.send(Event::Failed { index: 0, error, ms: 0 }).await;
            }
        }
        self.tell_tx(&out).await;
    }

    /// Runs a query so that its failure leaves the user's transaction as it was.
    async fn guarded(&self, state: &mut State, query: Statement, options: Options, out: &Out) {
        let guard = self.tx() == Tx::Open;
        if guard && self.exec(&format!("SAVEPOINT {REFINE}")).await.is_err() {
            self.set_tx(Tx::Failed);
        }
        self.work(state, &[query], options, out).await;
        if !guard || self.is_lost() {
            return;
        }
        if self.tx() == Tx::Failed
            && self.clean_up(&format!("ROLLBACK TO SAVEPOINT {REFINE}")).await.is_ok()
        {
            self.set_tx(Tx::Open);
        }
        if self.clean_up(&format!("RELEASE SAVEPOINT {REFINE}")).await.is_err() {
            self.set_tx(Tx::Failed);
        }
    }

    /// Writes the new query, and makes sure that Postgres accepts it. The open result stays open.
    async fn refined(
        &self,
        state: &State,
        statement: &str,
        how: &Refinement,
    ) -> Result<String, PgFail> {
        let statements = sql::split(statement);
        let [Statement { text, kind: Kind::Cursor, .. }] = statements.as_slice() else {
            return Err(rejected(if how.is_empty() {
                "Only the rows of a single query can be read again, because another statement could \
                 change data."
            } else {
                "Only the result of a single query can be sorted or filtered."
            }));
        };
        if sql::locks_rows(text) {
            return Err(not_again("locks the rows it returns", how));
        }
        // An error must not end the transaction that is open, be it the user's or the result's.
        let holder = state.cursor.as_ref().map(|cursor| cursor.holder);
        let guard = self.tx() != Tx::Auto || holder == Some(Holder::Rustgres);
        if guard {
            let guarded = self.exec(&format!("SAVEPOINT {REFINE}")).await;
            if let Err(e) = guarded {
                return Err(self.failed_statement(false, e).await);
            }
        }
        let checked = self.checked(text, how).await;
        if guard {
            let undo = format!("ROLLBACK TO SAVEPOINT {REFINE}; RELEASE SAVEPOINT {REFINE}");
            self.clean_up(&undo).await.map_err(|e| self.fail(e))?;
        }
        checked
    }

    async fn checked(&self, text: &str, how: &Refinement) -> Result<String, PgFail> {
        // In this order, as in `query`.
        let (prepared, plan) = tokio::join!(
            biased;
            async { self.client().await.prepare(text).await },
            self.plan(text, true)
        );
        let prepared = prepared.map_err(|e| self.fail(e))?;
        let plan = plan.map_err(|e| self.fail(e))?;
        if self.side_effects(&plan).await.map_err(|e| self.fail(e))? == Some(true) {
            return Err(not_again("calls a function that may change data", how));
        }
        let names: Vec<&str> = prepared.columns().iter().map(|column| column.name()).collect();
        let query = how.query(text, &names).map_err(|message| rejected(&message))?;
        self.client().await.prepare(&query).await.map_err(|e| self.fail(e))?;
        Ok(query)
    }

    async fn work(&self, state: &mut State, statements: &[Statement], options: Options, out: &Out) {
        state.options = options;
        if self.reopened.swap(false, Ordering::Relaxed) {
            let message = "The connection had closed and was reopened. Temporary tables and \
                           settings from before are gone.";
            let notice = Event::Notice { severity: "WARNING".into(), message: message.into() };
            let _ = out.send(notice).await;
        }
        for (index, statement) in statements.iter().enumerate() {
            let last = index + 1 == statements.len();
            let started = Instant::now();
            let begin = self.limited(options.timeout_ms, self.begin(state, index, statement, out));
            let result = match begin.await {
                Ok(true) => {
                    let work = self.statement(state, index, statement, last, out);
                    self.limited(options.timeout_ms, work).await
                }
                Ok(false) => Ok(()),
                // Nothing of it runs yet.
                Err(Stop::Closed) => return,
                Err(fail) => Err(fail),
            };
            match result {
                Ok(()) => {}
                Err(Stop::Closed) => return self.abandon(state).await,
                Err(Stop::Fail(error)) => {
                    if error.kind == FailKind::Connection {
                        self.set_tx(Tx::Auto);
                    }
                    let ms = started.elapsed().as_millis() as u64;
                    let _ = out.send(Event::Failed { index, error, ms }).await;
                    return;
                }
            }
        }
    }

    /// Waits for the session to be free. A cancel is for the work that goes on, and not for what
    /// waits behind it. Fails when there is no such work and the user cancels, and when the session
    /// has ended meanwhile.
    async fn start(&self) -> Result<MutexGuard<'_, State>, PgFail> {
        let refused = || self.not_ended().err().unwrap_or_else(not_run);
        let mut cancels = self.cancels.subscribe();
        let state = tokio::select! {
            state = self.state.lock() => state,
            _ = cancels.changed() => return Err(refused()),
        };
        self.set_stopped(None);
        self.postgres_done.store(false, Ordering::SeqCst);
        self.tidying.store(false, Ordering::SeqCst);
        // Last, so that whoever cancels or ends the session from here on finds it busy and stops
        // the work. What a cancel has set at the last moment is lost.
        self.not_ended()?;
        if cancels.has_changed().unwrap_or(false) {
            return Err(not_run());
        }
        Ok(state)
    }

    /// Fails when nothing may begin on the session any more.
    fn not_ended(&self) -> Result<(), PgFail> {
        match self.ended.get() {
            Some(why) => Err(PgFail::new(FailKind::Connection, *why)),
            None => Ok(()),
        }
    }

    /// The same for work that sends events, which then tell why it does not begin.
    async fn start_for(
        &self,
        statement: Option<&Statement>,
        out: &Out,
    ) -> Option<MutexGuard<'_, State>> {
        match self.start().await {
            Ok(state) => Some(state),
            Err(fail) => {
                self.end_unrun(statement, fail, out).await;
                None
            }
        }
    }

    /// Waits until the open result can be read. A stop meanwhile leaves it open, so that is no
    /// failure of the result.
    async fn start_reading(&self) -> Result<MutexGuard<'_, State>, PgFail> {
        let begin = async {
            let mut state = self.start().await?;
            self.ready(&mut state).await?;
            Ok(state)
        };
        begin.await.map_err(|fail: PgFail| match fail.kind {
            FailKind::Cancelled => rejected(&fail.message),
            _ => fail,
        })
    }

    /// Ends a run of which nothing was sent to Postgres.
    async fn end_unrun(&self, statement: Option<&Statement>, error: PgFail, out: &Out) {
        if let Some(statement) = statement.filter(|_| self.ended.get().is_none()) {
            let _ = out.send(announced(0, statement)).await;
        }
        let _ = out.send(Event::Failed { index: 0, error, ms: 0 }).await;
        self.tell_tx(out).await;
    }

    /// Tells what became of the transaction, as the last event.
    async fn tell_tx(&self, out: &Out) {
        // That of a session that has ended ends with it.
        let state = if self.ended.get().is_some() { Tx::Auto } else { self.tx() };
        let _ = out.send(Event::Tx { state }).await;
    }

    fn set_stopped(&self, stopped: Option<Stopped>) {
        self.stopped.send_replace(stopped);
    }

    fn is_cancelled(&self) -> bool {
        matches!(*self.stopped.borrow(), Some(Stopped::ByUser))
    }

    /// Waits until the user cancels.
    async fn cancelled(&self) {
        let by_user = |why: &Option<Stopped>| matches!(why, Some(Stopped::ByUser));
        let _ = self.stopped.subscribe().wait_for(by_user).await;
    }

    /// Stops the work after `ms`. It then ends with an error of its own, so that it can clean up.
    async fn limited<T>(&self, ms: Option<u64>, work: impl Future<Output = T>) -> T {
        let late = async {
            let Some(ms) = ms else { return pending().await };
            tokio::time::sleep(Duration::from_millis(ms)).await;
            Stopped::AfterMs(ms)
        };
        self.stop_when(late, work).await
    }

    /// Stops the work when `signal` ends or the user cancels, and waits until it has ended.
    async fn stop_when<T>(
        &self,
        signal: impl Future<Output = Stopped>,
        work: impl Future<Output = T>,
    ) -> T {
        let mut work = pin!(work);
        tokio::select! {
            biased;
            result = &mut work => return result,
            // Whoever set this has already asked Postgres.
            () = self.cancelled() => {
                tokio::select! {
                    biased;
                    result = &mut work => return result,
                    () = tokio::time::sleep(CANCEL_AGAIN) => {}
                }
            }
            why = signal => drop(self.stop(why)),
        }
        // A request that arrives between two steps of the work has no effect, so repeat it.
        loop {
            let ask = async {
                let _ = self.ask_to_stop(self.requests.begin()).await;
                tokio::time::sleep(CANCEL_AGAIN).await;
            };
            tokio::select! {
                biased;
                result = &mut work => return result,
                () = ask => {}
            }
        }
    }

    /// Announces a statement and waits until it may run. False when that is not needed any more.
    async fn begin(
        &self,
        state: &mut State,
        index: usize,
        statement: &Statement,
        out: &Out,
    ) -> Result<bool, Stop> {
        send(out, announced(index, statement)).await?;
        let gives_up = matches!(statement.kind, Kind::Rollback { .. }) && self.tx() != Tx::Auto;
        tokio::select! {
            ready = self.ready(state) => match ready {
                Ok(()) => return Ok(true),
                // It was refused only to save the transaction.
                Err(fail) if gives_up && fail.kind == FailKind::Rejected => {}
                Err(fail) => return Err(fail.into()),
            },
            () = out.closed() => return Err(Stop::Closed),
        }
        // The end of the connection rolls back, and nothing can stop that.
        let message = self.give_up(state).await.message;
        send(out, Event::Notice { severity: "WARNING".into(), message }).await?;
        send(out, Event::Done { index, rows: 0, ms: 0, end: End::All, open: false }).await?;
        Ok(false)
    }

    async fn statement(
        &self,
        state: &mut State,
        index: usize,
        statement: &Statement,
        last: bool,
        out: &Out,
    ) -> Result<(), Stop> {
        let Statement { text, kind, .. } = statement;
        self.close_cursor(state).await?;
        self.still_wanted_by(out).await?;
        let started = Instant::now();
        if !state.options.autocommit && self.tx() == Tx::Auto && opens_transaction(statement) {
            self.exec("BEGIN").await.map_err(|e| self.fail(e))?;
            self.set_tx(Tx::Open);
        }
        if let Some(replacement) = self.replacement(text) {
            self.exec(&replacement).await.map_err(|e| self.fail(e))?;
            return send(out, Event::Done { index, rows: 0, ms: 0, end: End::All, open: false })
                .await;
        }
        let (rows, end) = match kind {
            Kind::CopyStdio => {
                return Err(rejected("COPY with STDIN or STDOUT is not supported.").into());
            }
            Kind::Cursor | Kind::Direct => self.query(state, index, statement, last, out).await?,
            Kind::Begin | Kind::End { .. } | Kind::Rollback { .. } | Kind::RollbackTo => {
                self.transaction(state, statement, out).await?;
                (0, End::All)
            }
        };
        let ms = started.elapsed().as_millis() as u64;
        let open = state.cursor.is_some();
        send(out, Event::Done { index, rows, ms, end, open }).await
    }

    /// Statements that would also drop the client library's prepared statements.
    fn replacement(&self, text: &str) -> Option<String> {
        let words = sql::first_words(text, 3);
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        match words.as_slice() {
            ["deallocate", "all"] | ["deallocate", "prepare", "all"] if self.tx() != Tx::Failed => {
                Some(DEALLOCATE_ALL.into())
            }
            ["discard", "all"] if self.tx() == Tx::Auto => {
                Some(format!("{DEALLOCATE_ALL}; {DISCARD_REST}"))
            }
            _ => None,
        }
    }

    /// Runs a transaction command and tracks the state it leaves.
    async fn transaction(
        &self,
        state: &mut State,
        statement: &Statement,
        out: &Out,
    ) -> Result<(), Stop> {
        let before = self.tx();
        let after = |chain: bool| if chain { Tx::Open } else { Tx::Auto };
        // Its notices are sent only when the state is set, because without a reader this ends there.
        let result = self.exec(&statement.text).await;
        if let Err(e) = result {
            let position = char_position(&e);
            let mut fail = self.fail(e);
            fail.position = position.map(|p| sql::utf16_offset(statement, p));
            // Postgres ends the transaction when COMMIT itself fails, but not on a syntax error.
            let ended =
                matches!(statement.kind, Kind::End { .. }) && !fail.is(&SqlState::SYNTAX_ERROR);
            if ended {
                self.end_failed("SELECT 1").await;
            }
            self.set_tx(if before == Tx::Auto || ended { Tx::Auto } else { Tx::Failed });
            // An error is the answer to a COMMIT only when nothing was committed.
            if ended && before != Tx::Auto && fail.is(&SqlState::QUERY_CANCELED) {
                fail = and_also(fail, "The transaction was rolled back.");
            }
            forward_notices(state, out).await?;
            return Err(fail.into());
        }
        self.set_tx(match statement.kind {
            Kind::End { chain } | Kind::Rollback { chain } => after(chain),
            _ => Tx::Open,
        });
        forward_notices(state, out).await?;
        if before == Tx::Failed && matches!(statement.kind, Kind::End { .. }) {
            let message = "The transaction had failed, so its changes were rolled back.";
            let event = Event::Notice { severity: "WARNING".into(), message: message.into() };
            send(out, event).await?;
        }
        Ok(())
    }

    async fn query(
        &self,
        state: &mut State,
        index: usize,
        statement: &Statement,
        last: bool,
        out: &Out,
    ) -> Result<(u64, End), Stop> {
        let text = &statement.text;
        let tx = self.tx();
        // A cursor locks only the rows that were fetched, and the user expects all of them.
        let mut use_cursor =
            statement.kind == Kind::Cursor && tx != Tx::Failed && !sql::locks_rows(text);
        let owns_tx = tx == Tx::Auto;
        if use_cursor {
            let guard = if owns_tx { "BEGIN".into() } else { format!("SAVEPOINT {CURSOR}") };
            if let Err(e) = self.exec(&guard).await {
                return Err(self.failed_statement(false, e).await.into());
            }
        }

        // The requests are sent at once, so that they cost one round trip, and in this order. When a
        // stop hits one of them, those after it only say that the transaction has failed.
        let (rounded, prepared, plan, unnamed) = tokio::join!(
            biased;
            self.rounds_floats(),
            async { self.client().await.prepare(text).await },
            self.plan(text, use_cursor),
            self.unnamed(use_cursor)
        );
        let prepared = match prepared {
            Ok(prepared) => prepared,
            Err(e) => {
                // A stop that hit the question before it is the reason why this failed too.
                let stopped =
                    |e: &tokio_postgres::Error| e.code() == Some(&SqlState::QUERY_CANCELED);
                let e = rounded.err().filter(stopped).unwrap_or(e);
                let position = char_position(&e).map(|p| sql::utf16_offset(statement, p));
                let mut fail = self.failed_statement(use_cursor && owns_tx, e).await;
                fail.position = position;
                forward_notices(state, out).await?;
                return Err(fail.into());
            }
        };
        if !prepared.params().is_empty() {
            if use_cursor {
                self.undo_guard(owns_tx).await?;
            }
            return Err(rejected("Query parameters such as $1 are not supported.").into());
        }
        if let Err(e) = self.learn_parts(state, prepared.columns()).await {
            return Err(self.failed_statement(use_cursor && owns_tx, e).await.into());
        }
        let parts = &state.parts;
        let mut columns: Vec<ColumnInfo> = prepared
            .columns()
            .iter()
            .map(|c| ColumnInfo::new(c.name(), c.type_(), parts))
            .collect();
        for ((column, fill), of) in columns.iter_mut().zip(&state.fills).zip(prepared.columns()) {
            column.fill = *fill;
            column.dates = holds_dates(of.type_(), parts);
        }
        let floats: Vec<bool> =
            prepared.columns().iter().map(|c| Depends::Floats.is_in(c.type_(), parts)).collect();
        // It fails only in a failed transaction, where nothing can be read either.
        tell_rounded(&mut columns, &floats, rounded.unwrap_or(false));

        let mut side_effects = false;
        let mut limit = state.options.row_limit;
        if use_cursor {
            match self.declare(text, plan, unnamed, owns_tx, limit).await {
                Ok(found) => {
                    side_effects = found;
                    limit = limit.filter(|_| !found);
                    if !owns_tx {
                        let release = format!("RELEASE SAVEPOINT {CURSOR}");
                        if let Err(e) = self.exec(&release).await {
                            return Err(self.failed_statement(false, e).await.into());
                        }
                    }
                }
                // Declaring plans the query without running it, so running it now is safe.
                Err(e) if e.code() == Some(&SqlState::FEATURE_NOT_SUPPORTED) => {
                    self.undo_guard(owns_tx).await?;
                    use_cursor = false;
                }
                Err(e) => return Err(self.failed_statement(owns_tx, e).await.into()),
            }
        }

        // Until here nothing of it has run.
        if let Err(stop) = self.still_wanted_by(out).await {
            if use_cursor && owns_tx {
                self.roll_back().await;
            } else if use_cursor && self.clean_up(&format!("CLOSE {CURSOR}")).await.is_err() {
                self.set_tx(Tx::Failed);
            }
            return Err(stop);
        }
        if !use_cursor {
            let result = self.direct(state, index, text, &columns, out).await;
            forward_notices(state, out).await?;
            return result;
        }
        let result_id = last.then(|| NEXT_RESULT.fetch_add(1, Ordering::Relaxed));
        let exported = columns[..columns.len().saturating_sub(state.hidden)].to_vec();
        let (holder, run_all) = match (owns_tx, side_effects) {
            (true, false) => (Holder::Rustgres, None),
            (true, true) => (Holder::Complete, Some("COMMIT".to_owned())),
            (false, false) => (Holder::User, None),
            (false, true) => {
                let all = format!("MOVE FORWARD ALL IN {CURSOR}; MOVE ABSOLUTE 0 IN {CURSOR}");
                (Holder::User, Some(all))
            }
        };
        state.cursor = Some(Cursor {
            result_id,
            last_used: Instant::now(),
            holder,
            columns: exported,
            floats,
        });
        if let Some(run_all) = run_all {
            let result = tokio::select! {
                result = self.exec(&run_all) => result,
                () = out.closed() => return Err(Stop::Closed),
            };
            forward_notices(state, out).await?;
            if let Err(e) = result {
                return Err(self.failed_fetch(state, self.fail(e)).await.into());
            }
        }
        let styles = self.styles();
        send(out, Event::Columns { index, result_id, limit, columns, styles }).await?;
        let page = match self.page(state, out).await {
            Ok(page) => page,
            Err(Stop::Fail(mut fail)) => {
                if holder == Holder::Complete {
                    fail = and_also(fail, "Its changes were saved.");
                }
                return Err(self.failed_fetch(state, fail).await.into());
            }
            Err(closed) => return Err(closed),
        };
        state.touch();
        forward_notices(state, out).await?;
        let end = match (page.rows < PAGE, last) {
            (true, _) => End::All,
            (false, true) => End::More,
            (false, false) => End::FirstPage,
        };
        // Shortened values can be read in full only while the cursor is open.
        if !last || (end == End::All && !page.shortened) {
            self.close_cursor(state).await?;
        }
        Ok((page.rows, end))
    }

    /// Asks what the types consist of that the client library cannot explain, such as a multirange
    /// of the user. Most results have none, and then this asks nothing.
    async fn learn_parts(
        &self,
        state: &mut State,
        columns: &[Column],
    ) -> Result<(), tokio_postgres::Error> {
        let mut ids = Vec::new();
        columns.iter().for_each(|column| unexplained(column.type_(), &mut ids));
        ids.retain(|id| !state.parts.contains_key(id));
        for id in ids {
            let rows = self.client().await.query_typed(PARTS, &[(&id, Type::OID)]).await?;
            let types = rows.iter().filter_map(|row| Type::from_oid(row.try_get(0).ok()?));
            state.parts.insert(id, types.collect());
        }
        Ok(())
    }

    /// Whether the session sends floats with fewer digits than they have. Postgres does not report
    /// a change of this by itself.
    async fn rounds_floats(&self) -> Result<bool, tokio_postgres::Error> {
        let rows = self.client().await.query_typed("SHOW extra_float_digits", &[]).await?;
        let digits = rows.first().and_then(|row| row.try_get::<_, String>(0).ok());
        Ok(digits.and_then(|digits| digits.parse::<i32>().ok()).is_some_and(|digits| digits < 1))
    }

    /// The query's plan. It names every function, also those inside views.
    async fn plan(&self, text: &str, wanted: bool) -> Result<Vec<Row>, tokio_postgres::Error> {
        if !wanted {
            return Ok(Vec::new());
        }
        // This protocol refuses text that holds several statements.
        self.client().await.query_typed(&format!("EXPLAIN (VERBOSE, COSTS OFF) {text}"), &[]).await
    }

    /// See `UNNAMED`.
    async fn unnamed(&self, wanted: bool) -> Result<Vec<Row>, tokio_postgres::Error> {
        if !wanted {
            return Ok(Vec::new());
        }
        self.client().await.query_typed(UNNAMED, &[]).await
    }

    /// Whether a planned query may change data. Absent when it calls no volatile function by name.
    async fn side_effects(&self, plan: &[Row]) -> Result<Option<bool>, tokio_postgres::Error> {
        let mut names = Vec::new();
        for line in plan {
            names.extend(sql::called_functions(line.try_get(0)?));
        }
        if names.is_empty() {
            return Ok(None);
        }
        let sql = format!(
            "SELECT bool_or(pronamespace <> 'pg_catalog'::regnamespace
                            OR proname <> ALL({HARMLESS}::name[]))
             FROM pg_catalog.pg_proc WHERE proname = ANY($1) AND provolatile = 'v'"
        );
        let found = self.client().await.query_typed(&sql, &[(&names, Type::NAME_ARRAY)]).await?;
        Ok(found.first().map(|row| row.try_get(0)).transpose()?.flatten())
    }

    /// Declares the cursor, and returns whether the query may have side effects.
    ///
    /// Moving a cursor back makes Postgres work out the rows again. With volatile functions that
    /// would change values the user has seen, or repeat side effects, so those rows are kept.
    ///
    /// For operators and casts, the rows are only kept. That does little harm when it was not needed.
    ///
    /// Side effects must happen for every row and must last, as they do in `psql`. Such a query is
    /// declared to outlive its transaction, so that ending the transaction runs all of it.
    async fn declare(
        &self,
        text: &str,
        plan: Result<Vec<Row>, tokio_postgres::Error>,
        unnamed: Result<Vec<Row>, tokio_postgres::Error>,
        owns_tx: bool,
        limit: Option<u64>,
    ) -> Result<bool, tokio_postgres::Error> {
        let (plan, unnamed) = (plan?, unnamed?);
        let side_effects = match self.side_effects(&plan).await? {
            None if shows_any(&plan, &unnamed)? => Some(false),
            found => found,
        };
        let hold = if side_effects == Some(true) && owns_tx { "WITH HOLD " } else { "" };
        // Side effects must happen for every row, so a limit cannot apply to them.
        let limit = limit.filter(|_| side_effects != Some(true));
        let limited = limit.map(|rows| format!(" LIMIT {rows}")).unwrap_or_default();
        let query = match side_effects {
            // Rows that outlive their transaction are kept anyway.
            Some(_) if hold.is_empty() => {
                format!("WITH q AS MATERIALIZED (\n{text}\n) SELECT * FROM q{limited}")
            }
            _ if limit.is_some() => format!("SELECT * FROM (\n{text}\n) AS q{limited}"),
            _ => text.to_owned(),
        };
        self.exec(&format!("DECLARE {CURSOR} SCROLL CURSOR {hold}FOR {query}")).await?;
        Ok(side_effects == Some(true))
    }

    async fn direct(
        &self,
        state: &mut State,
        index: usize,
        text: &str,
        columns: &[ColumnInfo],
        out: &Out,
    ) -> Result<(u64, End), Stop> {
        let stream = self.client().await.simple_query_raw(text).await.map_err(|e| self.fail(e))?;
        match self
            .read(state, stream, Page::default(), DIRECT_LIMIT, Some((index, columns)), out)
            .await
        {
            Ok(Page { rows, .. }) if rows > DIRECT_LIMIT && !columns.is_empty() => {
                Ok((rows, End::Discarded))
            }
            Ok(Page { rows, .. }) => Ok((rows, End::All)),
            Err(Stop::Fail(fail)) => {
                if self.tx() != Tx::Auto {
                    self.set_tx(Tx::Failed);
                }
                Err(fail.into())
            }
            Err(closed) => Err(closed),
        }
    }

    /// Sends the next page from the cursor.
    async fn page(&self, state: &mut State, out: &Out) -> Result<Page, Stop> {
        let steps = PAGE_STEPS.map(|rows| format!("FETCH {rows} FROM {CURSOR}"));
        // Every request is sent at once, so the steps do not wait for each other's replies.
        let mut streams = Vec::with_capacity(steps.len());
        for step in &steps {
            streams
                .push(self.client().await.simple_query_raw(step).await.map_err(|e| self.fail(e))?);
        }
        let mut page = Page::default();
        for stream in streams {
            page = self.read(state, stream, page, PAGE, None, out).await?;
        }
        Ok(page)
    }

    /// Sends up to `limit` rows, adding them to `page`.
    async fn read(
        &self,
        state: &mut State,
        stream: SimpleQueryStream,
        mut page: Page,
        limit: u64,
        columns: Option<(usize, &[ColumnInfo])>,
        out: &Out,
    ) -> Result<Page, Stop> {
        let mut rows = 0;
        let mut stream = pin!(stream);
        loop {
            let message = tokio::select! {
                biased;
                Some(notice) = state.notices.recv() => {
                    send(out, notice).await?;
                    continue;
                }
                message = stream.next() => message,
                () = out.closed() => return Err(Stop::Closed),
            };
            match message {
                None => return Ok(page),
                Some(Err(e)) => return Err(self.fail(e).into()),
                Some(Ok(SimpleQueryMessage::RowDescription(_))) => {
                    if let Some((index, columns)) = columns {
                        let (columns, styles) = (columns.to_vec(), self.styles());
                        let event =
                            Event::Columns { index, result_id: None, limit: None, columns, styles };
                        send(out, event).await?;
                    }
                }
                Some(Ok(SimpleQueryMessage::Row(row))) => {
                    rows += 1;
                    if rows <= limit {
                        send(out, Event::Row(page.cells(&row)?)).await?;
                    }
                }
                Some(Ok(SimpleQueryMessage::CommandComplete(count))) => page.rows += count,
                Some(Ok(_)) => {}
            }
        }
    }

    async fn exec(&self, text: &str) -> Result<(), tokio_postgres::Error> {
        self.client().await.batch_execute(text).await
    }

    /// Ends a transaction that Rustgres opened.
    async fn roll_back(&self) {
        let _ = self.clean_up("ROLLBACK").await;
    }

    /// Runs a command that must not be stopped. A request to stop can begin right after this has
    /// looked for one, so the command is repeated when it was stopped.
    async fn clean_up(&self, command: &str) -> Result<(), tokio_postgres::Error> {
        for _ in 0..20 {
            match self.exec(command).await {
                Err(e) if e.code() == Some(&SqlState::QUERY_CANCELED) => {}
                result => return result,
            }
        }
        self.exec(command).await
    }

    /// Rolls back what is left after a `COMMIT` that failed. Postgres ends the transaction by itself
    /// only when it has begun to commit, and a stop can come before that. `check` is refused then.
    async fn end_failed(&self, check: &str) {
        let checked = self.clean_up(check).await;
        if checked.is_err_and(|e| e.code() == Some(&SqlState::IN_FAILED_SQL_TRANSACTION)) {
            self.roll_back().await;
        }
    }

    /// Undoes the `BEGIN` or savepoint made before declaring a cursor.
    async fn undo_guard(&self, owns_tx: bool) -> Result<(), PgFail> {
        let undo = match owns_tx {
            true => "ROLLBACK".into(),
            false => undo_savepoint(),
        };
        self.clean_up(&undo).await.map_err(|e| self.fail(e))
    }

    /// Cleans up after a failed statement: ends our own transaction, or marks the user's as failed.
    async fn failed_statement(&self, owns_tx: bool, e: tokio_postgres::Error) -> PgFail {
        let fail = self.fail(e);
        if owns_tx {
            self.roll_back().await;
        } else if self.tx() != Tx::Auto {
            self.set_tx(Tx::Failed);
        }
        fail
    }

    async fn failed_fetch(&self, state: &mut State, fail: PgFail) -> PgFail {
        match state.cursor.take().map(|cursor| cursor.holder) {
            Some(Holder::Rustgres) => self.roll_back().await,
            // It does not exist if the query itself failed.
            Some(Holder::Complete) => self.end_failed(&format!("CLOSE {CURSOR}")).await,
            _ => self.set_tx(Tx::Failed),
        }
        fail
    }

    async fn close_cursor(&self, state: &mut State) -> Result<(), PgFail> {
        let Some(cursor) = state.cursor.take() else { return Ok(()) };
        let owns_tx = cursor.holder == Holder::Rustgres;
        let close = format!("CLOSE {CURSOR}");
        let closed = match cursor.holder {
            // When this is stopped, the transaction is rolled back, and the statement has failed.
            Holder::Rustgres => self.exec("COMMIT").await,
            Holder::User => self.exec(&close).await,
            Holder::Complete => self.clean_up(&close).await,
        };
        match closed {
            Ok(()) => Ok(()),
            Err(e) => Err(self.failed_statement(owns_tx, e).await),
        }
    }

    /// Stops work whose reader has gone, and waits until it has ended.
    async fn abandon(&self, state: &mut State) {
        drop(self.stop(Stopped::ByUser));
        // That request can get lost, and then `stop_when` repeats it. This statement has nothing in
        // it that a request could stop, so it does not wait for any. Postgres answers it as soon as
        // the work has ended.
        let _ = self.stop_when(pending(), self.unguarded.batch_execute("")).await;
        let check = match state.cursor.take().map(|cursor| cursor.holder) {
            Some(Holder::Rustgres) => return self.roll_back().await,
            Some(Holder::Complete) => return self.end_failed(&format!("CLOSE {CURSOR}")).await,
            Some(Holder::User) => format!("CLOSE {CURSOR}"),
            None => "SELECT 1".into(),
        };
        // The cancel request may have arrived too late to fail the user's transaction.
        if self.tx() != Tx::Auto && self.exec(&check).await.is_err() {
            self.set_tx(Tx::Failed);
        }
    }

    /// Sends one page of an open result, starting at `offset`.
    pub async fn rows(&self, result_id: u64, offset: u64, out: Out) {
        let state = tokio::select! {
            state = self.start_reading() => state,
            () = out.closed() => return,
        };
        let state = &mut *match state {
            Ok(state) => state,
            Err(fail) => return self.end_unrun(None, fail, &out).await,
        };
        let started = Instant::now();
        let result = async {
            self.use_cursor(state, result_id)?;
            self.exec(&format!("MOVE ABSOLUTE {offset} IN {CURSOR}"))
                .await
                .map_err(|e| self.fail(e))?;
            self.page(state, &out).await
        };
        let result = result.await;
        state.touch();
        let event = match result {
            Ok(Page { rows, .. }) => {
                let ms = started.elapsed().as_millis() as u64;
                let end = if rows < PAGE { End::All } else { End::More };
                Event::Done { index: 0, rows, ms, end, open: true }
            }
            // The browser scrolled on. The unread rows are discarded and the result stays open.
            Err(Stop::Closed) => return,
            Err(Stop::Fail(fail)) => {
                let ms = started.elapsed().as_millis() as u64;
                Event::Failed { index: 0, error: self.failed_page(state, fail).await, ms }
            }
        };
        let _ = out.send(event).await;
        self.tell_tx(&out).await;
    }

    /// Counts all rows of an open result, which makes Postgres run the query to its end.
    pub async fn count(&self, result_id: u64) -> Result<u64, PgFail> {
        let state = &mut *self.start_reading().await?;
        self.use_cursor(state, result_id)?;
        let count = format!("MOVE ABSOLUTE 0 IN {CURSOR}; MOVE FORWARD ALL IN {CURSOR}");
        let messages = match self.client().await.simple_query(&count).await {
            Ok(messages) => messages,
            Err(e) => return Err(self.failed_page(state, self.fail(e)).await),
        };
        state.touch();
        let counts = messages.iter().filter_map(|message| match message {
            SimpleQueryMessage::CommandComplete(count) => Some(*count),
            _ => None,
        });
        Ok(counts.last().unwrap_or(0))
    }

    /// Checks the user's choices and the result before a download, and returns the key for it.
    /// The result stays open for longer than the download may take to begin.
    pub async fn prepare_export(&self, order: Order) -> Result<String, PgFail> {
        let state = &mut *self.start_reading().await?;
        self.use_cursor(state, order.result_id)?;
        // The query itself may have changed the setting.
        if state.cursor.as_ref().is_some_and(|cursor| cursor.floats.contains(&true)) {
            let rounded = match self.rounds_floats().await {
                Ok(rounded) => rounded,
                Err(e) => return Err(self.failed_page(state, self.fail(e)).await),
            };
            if let Some(cursor) = &mut state.cursor {
                tell_rounded(&mut cursor.columns, &cursor.floats, rounded);
            }
        }
        let (_, columns) = chosen(&order, &self.use_cursor(state, order.result_id)?.columns)?;
        Encoder::new(&order.choices, &columns, &self.styles()).map_err(|e| rejected(&e))?;
        // Only Postgres knows whether the connection still works.
        if let Err(e) = self.exec(&format!("MOVE ABSOLUTE 0 IN {CURSOR}")).await {
            return Err(self.failed_page(state, self.fail(e)).await);
        }
        state.touch();
        self.exports.add(order).map_err(|e| rejected(&e.to_string()))
    }

    /// Whether an export goes on, was ordered and can still begin, or has just ended untold.
    pub fn has_exports(&self) -> bool {
        self.exports.any_open()
    }

    /// Takes a prepared export for its download.
    pub fn begin_export(&self, key: &str) -> Result<Download, NotBegun> {
        self.exports.begin(key)
    }

    /// Writes an open result, or the part that was asked for, to `out`. The result stays open.
    ///
    /// `out` closes at the end in any case. Only `Download::ending` tells whether the file is whole.
    pub async fn export(&self, download: Download, out: Parts) {
        let Download { order, ending, stops } = download;
        let mut state = match self.start().await {
            Ok(state) => state,
            Err(fail) => {
                let cancelled = fail.kind == FailKind::Cancelled;
                let error = if cancelled { EXPORT_CANCELLED.into() } else { fail.message };
                ending.tell(Exported { rows: 0, error: Some(error) });
                return;
            }
        };
        let state = &mut *state;
        let mut rows = 0;
        // A cancel would fail the user's transaction, and a lost network is no wish to lose it.
        let spare = state.cursor.as_ref().is_some_and(|cursor| cursor.holder == Holder::User);
        let ready = tokio::select! {
            ready = self.ready(state) => ready,
            () = out.closed() => Ok(()),
        };
        // The user may have stopped it while it waited for its turn.
        let ended = if out.is_closed() {
            // Nobody waited for its turn, so there is nothing to stop.
            Err(Stop::Closed)
        } else if self.exports.stops() != stops {
            Ok(Some(EXPORT_CANCELLED.into()))
        } else if let Err(fail) = ready {
            // The result stays as it is.
            ending.tell(Exported { rows, error: Some(fail.message) });
            return;
        } else {
            let work = self.write_rows(state, &order, &mut rows, &out);
            let hung_up = async {
                if spare {
                    pending::<()>().await;
                }
                out.closed().await;
                Stopped::HungUp
            };
            self.stop_when(hung_up, work).await
        };
        let error = match ended {
            Ok(error) => error,
            Err(Stop::Closed) => Some(DOWNLOAD_STOPPED.into()),
            Err(Stop::Fail(fail)) => Some(self.failed_page(state, fail).await.message),
        };
        state.touch();
        ending.tell(Exported { rows, error });
    }

    /// Returns why the file is not whole, when that harmed neither the result nor the transaction,
    /// such as a cancel between two statements.
    async fn write_rows(
        &self,
        state: &mut State,
        order: &Order,
        rows: &mut u64,
        out: &Parts,
    ) -> Result<Option<String>, Stop> {
        let cancelled = || Ok(Some(EXPORT_CANCELLED.into()));
        let (places, columns) = chosen(order, &self.use_cursor(state, order.result_id)?.columns)?;
        let first = order.part.as_ref().map_or(0, |part| part.first);
        let most = order.part.as_ref().map(|part| part.rows);
        let encoder = Encoder::new(&order.choices, &columns, &self.styles());
        let mut encoder = encoder.map_err(|message| rejected(&message))?;
        let mut part = encoder.head();
        self.exec(&format!("MOVE ABSOLUTE {first} IN {CURSOR}")).await.map_err(|e| self.fail(e))?;
        loop {
            // In this order, because a cancel looks at `postgres_done` after it has said so.
            self.postgres_done.store(false, Ordering::SeqCst);
            let client = self.client().await;
            if self.is_cancelled() {
                return cancelled();
            }
            if out.is_closed() {
                return Err(Stop::Closed);
            }
            let before = *rows;
            let batch = most.map_or(EXPORT_BATCH, |most| EXPORT_BATCH.min(most - before));
            let fetch = format!("FETCH {batch} FROM {CURSOR}");
            let stream = client.simple_query_raw(&fetch).await.map_err(|e| self.fail(e))?;
            let mut stream = pin!(stream);
            let mut wanted = true;
            while let Some(message) = stream.next().await {
                // Postgres finishes a `FETCH` before it sends the first of its rows.
                self.postgres_done.store(true, Ordering::SeqCst);
                match message.map_err(|e| self.fail(e))? {
                    // After a cancel, the rest is thrown away, so that the statement ends.
                    SimpleQueryMessage::Row(row) if wanted => {
                        *rows += 1;
                        let value = |place: &usize| row.try_get(*place).map_err(PgFail::from);
                        let values: Vec<Option<&str>> =
                            places.iter().map(value).collect::<Result<_, _>>()?;
                        part.extend(encoder.row(&values));
                        if part.len() >= EXPORT_PART {
                            wanted = self.deliver(std::mem::take(&mut part), out).await?;
                        }
                    }
                    _ => {}
                }
            }
            if !wanted {
                return cancelled();
            }
            self.use_cursor(state, order.result_id)?;
            if *rows - before < batch || most == Some(*rows) {
                break;
            }
        }
        if let Some(most) = most.filter(|most| *rows < *most) {
            return Ok(Some(format!(
                "Postgres gave only {rows} of the {most} selected rows. Run the query again."
            )));
        }
        part.extend(encoder.tail());
        if self.deliver(part, out).await? { Ok(None) } else { cancelled() }
    }

    /// Hands over a part of the file. Returns false when the user cancelled before the browser
    /// took it, because a download can stand still for as long as the browser likes.
    async fn deliver(&self, part: Vec<u8>, out: &Parts) -> Result<bool, Stop> {
        // A row can have many megabytes, so a wide part waits only when no other does.
        let slots = if part.len() > 2 * EXPORT_PART { out.max_capacity() } else { 1 };
        let mut free = tokio::select! {
            biased;
            () = self.cancelled() => return Ok(false),
            free = out.reserve_many(slots) => free.map_err(|_| Stop::Closed)?,
        };
        if let Some(slot) = free.next() {
            slot.send(part);
        }
        Ok(true)
    }

    /// How an export ended, or nothing while it goes on.
    pub fn export_end(&self, key: &str) -> Result<Option<Exported>, NotBegun> {
        self.exports.end(key)
    }

    /// The full value of one cell. Rows and columns count from 0.
    pub async fn cell(
        &self,
        result_id: u64,
        row: u64,
        column: usize,
    ) -> Result<Option<String>, PgFail> {
        let state = &mut *self.start_reading().await?;
        self.use_cursor(state, result_id)?;
        let fetch = format!("FETCH ABSOLUTE {} FROM {CURSOR}", row.saturating_add(1));
        let messages = match self.client().await.simple_query(&fetch).await {
            Ok(messages) => messages,
            Err(e) => return Err(self.failed_page(state, self.fail(e)).await),
        };
        state.touch();
        let found = messages.iter().find_map(|message| match message {
            SimpleQueryMessage::Row(row) if column < row.len() => Some(row.try_get(column)),
            _ => None,
        });
        let value = found.ok_or_else(no_cell)??;
        Ok(value.map(str::to_owned))
    }

    /// The full values of several cells, in the order asked. Each row is read once.
    pub async fn cells(
        &self,
        result_id: u64,
        wanted: &[RowCells],
    ) -> Result<Vec<Vec<Option<String>>>, PgFail> {
        let count: usize = wanted.iter().map(|at| at.columns.len()).sum();
        if count > FULL_VALUES || wanted.len() > FULL_VALUES {
            let message = format!("At most {FULL_VALUES} long values can be read at a time.");
            return Err(rejected(&message));
        }
        // Postgres takes no larger number here.
        if wanted.iter().any(|at| at.row >= i32::MAX as u64) {
            return Err(no_cell());
        }
        let state = &mut *self.start_reading().await?;
        self.use_cursor(state, result_id)?;
        let fetch = |at: &RowCells| format!("FETCH ABSOLUTE {} FROM {CURSOR}", at.row + 1);
        let fetches: Vec<String> = wanted.iter().map(fetch).collect();
        let (values, bytes) = match self.read_cells(&fetches.join("; "), wanted).await {
            Ok(read) => read,
            Err(e) => return Err(self.failed_page(state, self.fail(e)).await),
        };
        state.touch();
        if bytes > FULL_BYTES {
            let message =
                "These values have more than 10 MB together. Export the selection instead.";
            return Err(rejected(message));
        }
        if values.len() < wanted.len() {
            return Err(no_cell());
        }
        Ok(values)
    }

    /// Reads a row with each `FETCH`, and returns the wanted values and how many bytes they have.
    /// Leaves out a row that does not exist, or lacks a wanted column. Keeps no more than
    /// [`FULL_BYTES`].
    async fn read_cells(
        &self,
        fetches: &str,
        wanted: &[RowCells],
    ) -> Result<(Vec<Vec<Option<String>>>, usize), tokio_postgres::Error> {
        let mut stream = pin!(self.client().await.simple_query_raw(fetches).await?);
        let mut rows = Vec::with_capacity(wanted.len());
        let mut bytes = 0;
        // It is read to its end in any case, or the tab's next statement would have to wait for it.
        while let Some(message) = stream.next().await {
            let SimpleQueryMessage::Row(row) = message? else { continue };
            let columns = &wanted[rows.len()].columns;
            if columns.iter().any(|column| *column >= row.len()) {
                continue;
            }
            let mut values = Vec::with_capacity(columns.len());
            for column in columns {
                values.push(keep(row.try_get(*column)?, &mut bytes));
            }
            rows.push(values);
        }
        Ok((rows, bytes))
    }

    /// Returns the plan of one statement. Analyzing runs it, and then undoes what it did.
    /// It is stopped when `gone` ends, because nobody waits for the plan any more.
    ///
    /// Must not be dropped before it ends, or its transaction stays open.
    pub async fn explain(
        &self,
        statement: &str,
        analyze: bool,
        gone: impl Future<Output = ()>,
    ) -> Result<String, PgFail> {
        let mut gone = pin!(gone);
        // Other work may keep this waiting for long enough that nobody wants the plan any more.
        let begin = async {
            let mut state = self.start().await?;
            self.ready(&mut state).await?;
            Ok::<_, PgFail>(state)
        };
        let mut state = tokio::select! {
            biased;
            () = &mut gone => return Err(not_run()),
            state = begin => state?,
        };
        let state = &mut *state;
        let statements = sql::split(statement);
        let [statement] = statements.as_slice() else {
            return Err(rejected("Select one statement to explain."));
        };
        self.close_cursor(state).await?;
        let owns_tx = match self.tx() {
            Tx::Auto => true,
            Tx::Open => false,
            Tx::Failed => return Err(rejected("Roll back the failed transaction first.")),
        };
        let guard = if owns_tx { "BEGIN".into() } else { format!("SAVEPOINT {CURSOR}") };
        if let Err(e) = self.exec(&guard).await {
            return Err(self.failed_statement(false, e).await);
        }
        let prefix = if analyze { "EXPLAIN (ANALYZE, BUFFERS) " } else { "EXPLAIN " };
        // This protocol refuses text that holds several statements.
        let query = format!("{prefix}{}", statement.text);
        let wanted = tokio::select! {
            biased;
            () = &mut gone => Err(not_run()),
            wanted = self.still_wanted() => wanted,
        };
        let work = async { self.client().await.query_typed(&query, &[]).await };
        let gone = async {
            gone.await;
            Stopped::ByUser
        };
        let result = match wanted {
            Ok(()) => Ok(self.stop_when(gone, work).await),
            Err(fail) => Err(fail),
        };
        if owns_tx {
            self.roll_back().await;
        } else {
            if self.clean_up(&undo_savepoint()).await.is_err() {
                self.set_tx(Tx::Failed);
            }
        }
        let rows = result?.map_err(|e| {
            let position = char_position(&e).map(|p| p.saturating_sub(prefix.len() as u32));
            let mut fail = self.fail(e);
            fail.position = position.map(|p| sql::utf16_offset(statement, p));
            fail
        })?;
        let lines: Result<Vec<&str>, _> = rows.iter().map(|row| row.try_get(0)).collect();
        Ok(lines?.join("\n"))
    }

    /// Applies statements that must each affect exactly one row. If any does not, none applies.
    /// `cancel` can stop this until Postgres has saved.
    ///
    /// Must not be dropped before it ends, or its transaction stays open.
    pub async fn apply(&self, script: &EditSql) -> Result<(), ApplyFail> {
        let failed = |error| ApplyFail::error(None, error);
        let state = &mut *self.start().await.map_err(failed)?;
        self.ready(state).await.map_err(failed)?;
        self.stop_when(pending(), self.write_and_save(state, script)).await
    }

    async fn write_and_save(&self, state: &mut State, script: &EditSql) -> Result<(), ApplyFail> {
        let failed = |error| ApplyFail::error(None, error);
        self.close_cursor(state).await.map_err(failed)?;
        if self.tx() != Tx::Auto {
            return Err(failed(rejected("Commit or roll back the open transaction first.")));
        }
        self.exec("BEGIN").await.map_err(|e| failed(self.fail(e)))?;
        if let Err(fail) = self.write(script).await {
            self.roll_back().await;
            return Err(fail);
        }
        // Deferred constraints are checked here. Only the answer tells how this ended, and not
        // whether anybody wished to stop it.
        let Err(e) = self.exec("COMMIT").await else { return Ok(()) };
        let error = self.fail(e);
        if error.kind == FailKind::Connection {
            return Err(ApplyFail::Unknown { error: Box::new(error) });
        }
        self.roll_back().await;
        Err(failed(error))
    }

    /// Writes everything, and returns when it may be saved.
    async fn write(&self, script: &EditSql) -> Result<(), ApplyFail> {
        let go_on = async || self.still_wanted().await.map_err(|e| ApplyFail::error(None, e));
        for (index, statement) in script.statements.iter().enumerate() {
            go_on().await?;
            let result = self.client().await.simple_query(statement).await;
            let messages = result.map_err(|e| ApplyFail::error(Some(index), self.fail(e)))?;
            let one = |m: &_| matches!(m, SimpleQueryMessage::CommandComplete(1));
            if !messages.iter().any(one) {
                return Err(ApplyFail::Conflict { index });
            }
        }
        if let Some(query) = &script.rewritten {
            go_on().await?;
            let result = self.client().await.simple_query(query).await;
            let messages = result.map_err(|e| ApplyFail::error(None, self.fail(e)))?;
            let index = messages.iter().find_map(|message| match message {
                SimpleQueryMessage::Row(row) => row.get(0)?.parse().ok(),
                _ => None,
            });
            if let Some(index) = index {
                return Err(ApplyFail::Conflict { index });
            }
        }
        go_on().await
    }

    /// Whether a query finds a row. Without an answer, also because it was stopped, it does not.
    pub async fn finds(&self, query: &str) -> bool {
        let Ok(mut state) = self.start().await else { return false };
        if self.ready(&mut state).await.is_err() {
            return false;
        }
        let work = async { self.client().await.simple_query(query).await };
        let Ok(messages) = self.stop_when(pending(), work).await else { return false };
        messages.iter().any(|message| matches!(message, SimpleQueryMessage::Row(_)))
    }

    /// Refuses everything that has not begun, stops what has, and closes the connection when that
    /// has ended. Postgres rolls back an open transaction.
    pub fn end(self: Arc<Self>, why: &'static str) -> impl Future<Output = ()> + Send {
        // Not only when somebody waits for the rest.
        let _ = self.ended.set(why);
        async move {
            // Not all work repeats a request by itself that Postgres did not get.
            let stop = async {
                loop {
                    let _ = self.cancel().await;
                    tokio::time::sleep(CANCEL_AGAIN).await;
                }
            };
            tokio::select! {
                biased;
                () = stop => {}
                _ = self.state.lock() => {}
            }
            // Commits what a query may have changed in ways that were not foreseen.
            self.close_idle_cursor(Duration::ZERO).await;
            // Whoever still waits for an answer to a request to stop would keep it open.
            self.line.close(PgFail::new(FailKind::Connection, why)).await;
        }
    }

    /// Stops the running statement, if there is one, and all exports. Fails when Postgres does not
    /// answer within 10 seconds, and is asked again then for as long as the statement runs.
    pub async fn cancel(&self) -> Result<(), PgFail> {
        self.exports.give_up(EXPORT_CANCELLED);
        // Counted before anything else, so that a statement that begins meanwhile waits for it.
        let request = self.requests.begin();
        if self.tidying.load(Ordering::SeqCst) {
            self.cancels.send_replace(());
        }
        if !self.is_busy() {
            return Ok(());
        }
        self.set_stopped(Some(Stopped::ByUser));
        self.ask_to_stop(request).await
    }

    /// Tells the work why it has to stop, and asks Postgres to stop it. The request goes on when
    /// nobody waits for it.
    fn stop(&self, why: Stopped) -> impl Future<Output = Result<(), PgFail>> + use<> {
        // In this order. Whoever sees the stop goes on to something that must not be stopped.
        let request = self.requests.begin();
        self.set_stopped(Some(why));
        self.ask_to_stop(request)
    }

    /// Asks Postgres to stop, unless it has nothing to do that may be stopped.
    fn ask_to_stop(&self, request: Request) -> impl Future<Output = Result<(), PgFail>> + use<> {
        let is_done = self.postgres_done.load(Ordering::SeqCst);
        let sent = (!is_done).then(|| self.requests.send(request));
        async move {
            match sent {
                Some(sent) => sent.await,
                None => Ok(()),
            }
        }
    }

    /// Closes the open result when it has not been used for `limit`. Leaves it open when that would
    /// have to wait for a request to stop. When one could still stop that, the connection is closed,
    /// or the result would keep its locks. The next statement would do that anyway.
    pub async fn close_idle_cursor(&self, limit: Duration) {
        let Ok(mut state) = self.state.try_lock() else { return };
        self.tidying.store(true, Ordering::SeqCst);
        // In this order, because a cancel counts its request before it looks at this.
        self.postgres_done.store(true, Ordering::SeqCst);
        let is_unused = |cursor: &Cursor| cursor.last_used.elapsed() >= limit;
        if self.requests.are_under_way() || !state.cursor.as_ref().is_some_and(is_unused) {
            return;
        }
        if self.requests.doubt().is_none() {
            let _ = self.close_cursor(&mut state).await;
        } else if self.tx() == Tx::Auto {
            self.give_up(&mut state).await;
        }
    }

    fn use_cursor<'a>(&self, state: &'a mut State, result_id: u64) -> Result<&'a Cursor, PgFail> {
        match &mut state.cursor {
            Some(cursor) if cursor.result_id == Some(result_id) => {
                cursor.last_used = Instant::now();
                Ok(cursor)
            }
            _ => Err(expired()),
        }
    }

    /// Cleans up when reading an open result failed. An expired result needs no cleaning.
    async fn failed_page(&self, state: &mut State, fail: PgFail) -> PgFail {
        match fail.kind {
            FailKind::Expired => fail,
            _ => self.failed_fetch(state, fail).await,
        }
    }

    /// Describes an error, preferring the reason the connection was lost.
    fn fail(&self, e: tokio_postgres::Error) -> PgFail {
        let lost = self.lost.lock().unwrap_or_else(PoisonError::into_inner);
        match lost.as_ref() {
            Some(reason) if e.is_closed() => {
                PgFail { kind: FailKind::Connection, ..reason.clone() }
            }
            _ => self.explain_stop(e.into()),
        }
    }

    /// Says who stopped a statement, where Postgres only says that it was stopped.
    fn explain_stop(&self, mut fail: PgFail) -> PgFail {
        if !fail.is(&SqlState::QUERY_CANCELED) {
            return fail;
        }
        match *self.stopped.borrow() {
            Some(Stopped::ByUser) => {
                fail.kind = FailKind::Cancelled;
                fail.message = "The statement was cancelled.".into();
            }
            Some(Stopped::AfterMs(ms)) => {
                fail.message = too_long(ms);
            }
            Some(Stopped::HungUp) => {
                fail.kind = FailKind::Cancelled;
                fail.message = DOWNLOAD_STOPPED.into();
            }
            None => {}
        }
        fail
    }
}

/// Notes at the columns with floats whether Postgres rounds them.
fn tell_rounded(columns: &mut [ColumnInfo], floats: &[bool], rounded: bool) {
    for (column, _) in columns.iter_mut().zip(floats).filter(|(_, floats)| **floats) {
        if matches!(column.depends, None | Some(Depends::Floats)) {
            column.depends = rounded.then_some(Depends::Floats);
        }
    }
}

/// Whether a plan shows one of these operators or casts. It also finds others of the same name,
/// which cannot be told apart here.
fn shows_any(plan: &[Row], unnamed: &[Row]) -> Result<bool, tokio_postgres::Error> {
    for name in unnamed {
        let name: &str = name.try_get(0)?;
        let shown =
            [format!(" {name} "), format!("({name} "), format!(".{name})"), format!("::{name}")];
        for line in plan {
            let line: &str = line.try_get(0)?;
            if shown.iter().any(|text| line.contains(text)) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Whether a statement starts a transaction when auto-commit is off, as it does in `psql`.
fn opens_transaction(statement: &Statement) -> bool {
    matches!(statement.kind, Kind::Cursor | Kind::Direct)
        && !sql::refuses_transaction(&statement.text)
}

fn too_long(ms: u64) -> String {
    format!("Stopped after {} s, the time limit in Settings.", ms as f64 / 1000.0)
}

/// Ends the savepoint that guards the user's transaction, and undoes what came after it.
fn undo_savepoint() -> String {
    format!("ROLLBACK TO SAVEPOINT {CURSOR}; RELEASE SAVEPOINT {CURSOR}")
}

/// What is said when a result is asked for that is not open any more.
pub fn expired() -> PgFail {
    let message = "This result is closed. Run the query again to load more rows.";
    PgFail::new(FailKind::Expired, message)
}

/// The columns of an export, and where the rows have them.
fn chosen(order: &Order, columns: &[ColumnInfo]) -> Result<(Vec<usize>, Vec<ColumnInfo>), PgFail> {
    let places = match &order.part {
        Some(part) => {
            part.fits(columns.len()).map_err(rejected)?;
            part.columns.clone()
        }
        None => (0..columns.len()).collect(),
    };
    let columns = places.iter().map(|place| columns[*place].clone()).collect();
    Ok((places, columns))
}

/// Adds what became of the changes.
fn and_also(mut fail: PgFail, what: &str) -> PgFail {
    fail.message = format!("{}. {what}", fail.message.trim_end_matches('.'));
    fail
}

fn rejected(message: &str) -> PgFail {
    PgFail::new(FailKind::Rejected, message)
}

fn no_cell() -> PgFail {
    rejected("The result has no such cell.")
}

/// Counts a value, and keeps it only while all together have no more than [`FULL_BYTES`].
fn keep(value: Option<&str>, bytes: &mut usize) -> Option<String> {
    *bytes += value.map_or(0, str::len);
    value.filter(|_| *bytes <= FULL_BYTES).map(str::to_owned)
}

/// Why a query is not run once more, be it to refine its result or only to read the rows again.
fn not_again(why: &str, how: &Refinement) -> PgFail {
    let purpose = if how.is_empty() { "" } else { " to sort or filter it" };
    rejected(&format!("This query {why}, so it is not run again{purpose}."))
}

/// What has been read of a result or page.
struct Page {
    /// The count Postgres reports, which may exceed the rows sent.
    rows: u64,
    /// Bytes of long values that may still be sent.
    allowance: usize,
    shortened: bool,
}

impl Default for Page {
    fn default() -> Self {
        Page { rows: 0, allowance: LONG_VALUES, shortened: false }
    }
}

impl Page {
    fn cells(&mut self, row: &SimpleQueryRow) -> Result<Vec<Cell>, PgFail> {
        let mut cells = Vec::with_capacity(row.len());
        for i in 0..row.len() {
            let cell = Cell::new(row.try_get(i)?, &mut self.allowance);
            self.shortened |= matches!(cell, Cell::Shortened { .. });
            cells.push(cell);
        }
        Ok(cells)
    }
}

fn announced(index: usize, statement: &Statement) -> Event {
    let Statement { text, start, end, .. } = statement;
    let ddl = sql::is_ddl(text);
    Event::Statement { index, start: *start, end: *end, sql: text.clone(), ddl }
}

fn not_run() -> PgFail {
    PgFail::new(FailKind::Cancelled, "Cancelled before this statement ran.")
}

async fn send(out: &Out, event: Event) -> Result<(), Stop> {
    out.send(event).await.map_err(|_| Stop::Closed)
}

async fn forward_notices(state: &mut State, out: &Out) -> Result<(), Stop> {
    while let Ok(notice) = state.notices.try_recv() {
        send(out, notice).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_past_the_limit_are_counted_but_not_kept() {
        let half = "x".repeat(FULL_BYTES / 2);
        let mut bytes = 0;
        for _ in 0..2 {
            assert_eq!(keep(Some(&half), &mut bytes).as_ref(), Some(&half));
        }
        assert_eq!(keep(None, &mut bytes), None);
        assert_eq!(keep(Some("y"), &mut bytes), None);
        assert_eq!(keep(Some(&half), &mut bytes), None);
        assert_eq!(bytes, FULL_BYTES / 2 * 3 + 1);
    }
}
