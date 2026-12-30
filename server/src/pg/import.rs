//! Writes the rows of a file to a table, completely or not at all.
//!
//! The rows go into a temporary table first, each as a JSON object of texts. One statement then
//! moves them, so that every row can be judged before any of them is written.
//!
//! `json_to_record` gives each text to the function that reads its type, with the length or
//! precision. A cast would not do: it cuts texts, reads some intervals wrongly, and can be
//! replaced by a user. A row of JSON also has no limit that the table itself does not have.
//!
//! The search path of the role stays as it is, because triggers may need it. It can put anything
//! before `pg_catalog`, so every name in these statements says where it is from.

mod check;
mod create;
mod existing;
mod preview;

pub use existing::{Affected, Existing};
pub use preview::{Described as TargetTable, Into, Warning, target, warnings};

use super::{
    catalog::{self, Object, TableMeta},
    connect::{Canceller, ConnConfig, Connected},
    edit::{self, quote},
    event::{FailKind, PgFail},
};
use crate::import::{Broken, Format, Reader, Row, Value, detect::Kind, json::each_item, shorten};
use existing::{Counts, Plan, State, affected};
use futures_util::SinkExt;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    io::{Cursor, Write},
    mem,
    pin::pin,
    sync::{
        Arc, Mutex as SyncMutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::{Mutex, watch};
use tokio_postgres::{
    Client, Statement,
    error::{DbError, SqlState},
    types::Type,
};

/// About how much text goes to Postgres at a time.
const PIECE: usize = 64 * 1024;
/// Texts longer than this are escaped only while they are sent, because that can make them many
/// times longer.
const LONG: usize = 1024;
/// How long a statement gets to stop before it is asked again.
const CANCEL_AGAIN: Duration = Duration::from_secs(1);
/// How long a request to stop can be without an answer before another one does not wait for it.
const CANCEL_LOST: Duration = Duration::from_secs(5);
/// How long Postgres gets to stop, before nobody waits for it any more.
const CANCEL_LIMIT: Duration = Duration::from_secs(10);
/// The most invalid values that are described.
const MAX_PROBLEMS: usize = 1000;
/// Where Postgres finds out that a row does not fit into a page. That depends on its values, so it
/// cannot be known before.
const TOO_WIDE: &str = "RelationGetBufferForTuple";
/// What to say when the rows were judged by a table that is not the same any more.
const CHANGED: &str = "The table was changed after this import began, so nothing was written. \
                       Import the file again.";
const READ_ONLY: &str = "This connection is read-only.";
/// The most dimensions that an array of Postgres can have.
const MAX_DIMENSIONS: usize = 6;
/// The temporary table.
const STAGE: &str = "pg_temp.rustgres_import";
const NOT_STOPPED: &str = "Postgres did not stop its work within 10 seconds";
/// What nobody can know after a connection was lost during `COMMIT`.
const UNKNOWN: &str = "The connection was lost while Postgres was saving the rows, so they may be \
                       in the table or not. Look before you import them again.";

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    pub schema: String,
    pub table: String,
    /// Whether the table is to be created, with the chosen columns.
    #[serde(default)]
    pub create: bool,
    pub format: Format,
    pub columns: Vec<Mapped>,
    /// All names that the preview showed. Others are reported, because nobody chose to leave
    /// them out.
    pub seen: Vec<String>,
    #[serde(default)]
    pub existing: Existing,
    /// Whether invalid rows are left out. Otherwise they stop the import.
    #[serde(default)]
    pub skip_invalid: bool,
}

/// Which column of the file goes to which column of the table.
#[derive(Debug, Clone, Deserialize)]
pub struct Mapped {
    pub from: String,
    pub to: String,
    /// The type of the column, when the table is to be created.
    pub kind: Option<Kind>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Progress {
    /// How many rows of the file were read so far.
    pub rows: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Problem {
    pub row: u64,
    pub line: u64,
    /// The name in the file, shortened when it is long. Absent when the row as a whole is wrong.
    pub column: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Problems {
    /// How many rows are invalid.
    pub rows: u64,
    /// The first 1,000 mistakes, in the order of the file.
    pub first: Vec<Problem>,
}

impl Problems {
    /// Adds a row with its mistakes, each with the name of its column. Keeps at most `limit`.
    fn add(&mut self, row: u64, line: u64, mistakes: &[(Option<&str>, String)], limit: usize) {
        self.rows += 1;
        for (column, message) in mistakes.iter().take(limit.saturating_sub(self.first.len())) {
            let column = column.map(shorten);
            self.first.push(Problem { row, line, column, message: shorten(message) });
        }
    }
}

/// A name that the preview did not show, so that its values were left out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Unexpected {
    pub name: String,
    /// How many rows have a value for it.
    pub rows: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Outcome {
    pub read: u64,
    /// Fewer than were read when a trigger or rule of the table skipped some.
    pub inserted: u64,
    /// Rows of the table that have the values of the file now. When triggers skipped rows, and
    /// there are such triggers for new rows and for changed ones, this includes the inserted ones,
    /// because nobody can tell them apart then.
    pub updated: u64,
    /// Rows of the file that were left out because the table has their key. It can have it from
    /// another row of the same file, when a trigger changes keys.
    pub kept: u64,
    /// Without the rows of other tables that a foreign key deleted with them.
    pub deleted: u64,
    /// The rows of the file that were skipped.
    pub invalid: Problems,
    pub unexpected: Vec<Unexpected>,
    /// The table, when the import created it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created: Option<Object>,
}

#[derive(Debug)]
pub enum ImportFail {
    Pg(PgFail),
    Broken(Broken),
    Invalid(Problems),
    /// Rows with the key of another row in the same file.
    Repeated(Problems),
    Refused(String),
    /// Nothing happened, and the import is still open.
    OutOfOrder {
        expected: u64,
    },
    /// The import was finished, undone or has failed.
    Ended,
    /// It was undone because the settings of its connection were changed.
    Outdated,
}

impl From<PgFail> for ImportFail {
    fn from(fail: PgFail) -> Self {
        match fail.kind {
            FailKind::Rejected => ImportFail::Refused(fail.message),
            _ => ImportFail::Pg(fail),
        }
    }
}

impl From<tokio_postgres::Error> for ImportFail {
    fn from(e: tokio_postgres::Error) -> Self {
        ImportFail::Pg(e.into())
    }
}

/// One import. It has a connection of its own and one transaction, which stays open until the
/// import ends.
pub struct Import {
    sql: String,
    affects: Vec<Affected>,
    canceller: Canceller,
    lost: Arc<SyncMutex<Option<PgFail>>>,
    cancelled: AtomicBool,
    /// Whether the connection has other settings now.
    outdated: SyncMutex<bool>,
    /// Whether Postgres did not stop in time. Work then ends without its answer.
    given_up: watch::Sender<bool>,
    last_used: SyncMutex<Instant>,
    stage: Mutex<Stage>,
}

enum Stage {
    Open(Box<Open>),
    /// Nothing was written.
    Undone,
    /// The same, because the settings of the connection were changed.
    Outdated,
    /// The connection was lost during `COMMIT`, so nobody can tell. Holds what to say about it.
    Unknown(PgFail),
    Committed(Outcome),
}

impl Stage {
    /// Takes the open import out, and leaves `Undone`. Work that fails or is dropped halfway then
    /// drops the connection, so that a file read in part can never be committed.
    fn take(&mut self) -> Result<Box<Open>, ImportFail> {
        match mem::replace(self, Stage::Undone) {
            Stage::Open(open) => Ok(open),
            Stage::Outdated => {
                *self = Stage::Outdated;
                Err(ImportFail::Outdated)
            }
            ended => {
                *self = ended;
                Err(ImportFail::Ended)
            }
        }
    }

    /// The same, but only when `number` is the next part. Otherwise the import stays open.
    fn take_at(&mut self, number: u64) -> Result<Box<Open>, ImportFail> {
        match self {
            Stage::Open(open) if open.next != number => {
                Err(ImportFail::OutOfOrder { expected: open.next })
            }
            _ => self.take(),
        }
    }
}

struct Open {
    client: Client,
    copy: Statement,
    reader: Reader,
    rows: Rows,
    /// What the values are made for.
    layout: Layout,
    plan: Plan,
    /// Whether invalid rows are left out.
    skip: bool,
    /// Whether this Postgres can check values without a function of ours.
    quick: bool,
    /// The number of the next part.
    next: u64,
}

impl Import {
    pub async fn begin(config: &ConnConfig, request: Request) -> Result<Import, ImportFail> {
        Ok(Import::open(config, request, false).await?.0)
    }

    /// Begins an import. A preview goes on without a column that every new row needs, and then this
    /// also returns what to say about it.
    async fn open(
        config: &ConnConfig,
        request: Request,
        preview: bool,
    ) -> Result<(Import, Option<String>), ImportFail> {
        check_choice(&request)?;
        if config.read_only {
            return Err(ImportFail::Refused(READ_ONLY.into()));
        }
        let reader = Reader::new(&request.format).map_err(ImportFail::Refused)?;
        let Connected { client, canceller, lost, .. } = config.connect().await?;
        let described = describe(&client, &request).await;
        let Described { plan, layout, targets, quick, lacks } =
            described.map_err(|fail| locked(fail, &request.table))?;
        if let Some(message) = lacks.clone().filter(|_| !preview) {
            return Err(ImportFail::Refused(message));
        }
        begin_transaction(&client, request.existing.begin()).await?;
        let copy = client.prepare(&format!("COPY {STAGE} FROM STDIN")).await?;
        let typed = !matches!(request.format, Format::Csv(_));
        let rows = Rows {
            header: !typed,
            updates: match &request.existing {
                Existing::Match { key, update: true } if typed => Some(key.clone()),
                _ => None,
            },
            seen: request.seen.into_iter().collect(),
            targets,
            known: 0,
            unexpected: Vec::new(),
            read: 0,
            problems: Problems::default(),
            limit: MAX_PROBLEMS,
        };
        let sql = plan.sql();
        let affects = plan.affects.clone();
        let open = Open {
            client,
            copy,
            reader,
            rows,
            layout,
            plan,
            skip: request.skip_invalid,
            quick,
            next: 0,
        };
        let import = Import {
            sql,
            affects,
            canceller,
            lost,
            cancelled: AtomicBool::new(false),
            outdated: SyncMutex::new(false),
            given_up: watch::Sender::new(false),
            last_used: SyncMutex::new(Instant::now()),
            stage: Mutex::new(Stage::Open(Box::new(open))),
        };
        Ok((import, lacks))
    }

    /// What `finish` will run.
    pub fn sql(&self) -> &str {
        &self.sql
    }

    /// The other tables that `finish` may change. When there are more by then, it refuses. Empty
    /// unless the table is replaced.
    pub fn affects(&self) -> &[Affected] {
        &self.affects
    }

    /// Takes the next part of the file. The first one has the number 0.
    pub async fn part(&self, number: u64, part: &[u8]) -> Result<Progress, ImportFail> {
        let mut stage = self.stage.lock().await;
        let mut open = stage.take_at(number)?;
        self.copy(&mut open, Some(part)).await?;
        if open.rows.known > 0 && open.rows.header {
            open.rows.check_names()?;
        }
        open.next += 1;
        let progress = Progress { rows: open.rows.read };
        *stage = Stage::Open(open);
        self.touch();
        Ok(progress)
    }

    /// Writes the rows to the table. `parts` is how many parts the file has, so that one that got
    /// lost is noticed. Asking again after the rows were saved gives the same answer.
    pub async fn finish(&self, parts: u64) -> Result<Outcome, ImportFail> {
        let mut stage = self.stage.lock().await;
        match &*stage {
            Stage::Committed(outcome) => return Ok(outcome.clone()),
            Stage::Unknown(fail) => return Err(fail.clone().into()),
            Stage::Open(_) | Stage::Undone | Stage::Outdated => {}
        }
        let mut open = stage.take_at(parts)?;
        self.copy(&mut open, None).await?;
        let Open { client, mut rows, mut layout, plan, skip, quick, .. } = *open;
        // A JSON file without rows has no names, and one with nothing but invalid rows neither.
        if (skip || rows.problems.rows == 0) && (rows.header || rows.valid() > 0) {
            rows.check_names()?;
        }
        if plan.create.is_none() {
            self.keep_table(&client, &layout).await?;
        }
        self.check(&client, &mut rows, &layout.types, quick, skip).await?;
        if rows.problems.rows > 0 && !skip {
            return Err(ImportFail::Invalid(rows.problems));
        }
        let mut created = None;
        if let Some(create) = &plan.create {
            let (made, table) = self.create(&client, create, layout).await?;
            layout = made;
            created = Some(table);
        }
        let Counts { inserted, updated, kept, deleted } =
            self.write(&client, &plan, &layout, &rows).await?;
        let unexpected = rows.unexpected();
        let outcome = Outcome {
            read: rows.read,
            inserted,
            updated,
            kept,
            deleted,
            invalid: rows.problems,
            unexpected,
            created,
        };
        self.go_on()?;
        // From here on only the answer of Postgres tells how it ended.
        *stage = Stage::Unknown(PgFail::new(FailKind::Connection, UNKNOWN));
        match self.answer(client.batch_execute("COMMIT")).await {
            Some(Ok(())) => {
                *stage = Stage::Committed(outcome.clone());
                self.touch();
                Ok(outcome)
            }
            failed => {
                let mut fail = match failed {
                    Some(Err(e)) => self.fail(e),
                    _ => PgFail::new(FailKind::Connection, format!("{NOT_STOPPED}.")),
                };
                if fail.kind == FailKind::Connection {
                    fail.message = format!("{UNKNOWN} ({})", fail.message);
                    *stage = Stage::Unknown(fail.clone());
                } else {
                    *stage = Stage::Undone;
                }
                Err(fail.into())
            }
        }
    }

    /// Undoes everything. False when the import was already committed, or may have been because
    /// the connection was lost at that moment. A server that does not stop cannot make this last
    /// longer than `CANCEL_LIMIT`.
    pub async fn cancel(&self) -> bool {
        // Work that runs sees this before its next statement, and the lock is free only after
        // that work has ended. So the import is either committed by then, or never will be.
        self.cancelled.store(true, Ordering::SeqCst);
        let mut lock = pin!(self.stage.lock());
        // The answer to the first request can stay away, and the statement goes on.
        let later = async {
            tokio::time::sleep(CANCEL_LOST).await;
            self.ask_to_stop().await;
        };
        let ask = async { tokio::join!(self.ask_to_stop(), later) };
        let mut stage = tokio::select! {
            biased;
            stage = &mut lock => stage,
            _ = tokio::time::timeout(CANCEL_LIMIT, ask) => {
                self.given_up.send_replace(true);
                lock.await
            }
        };
        // Without its connection the transaction is rolled back.
        drop(stage.take());
        matches!(*stage, Stage::Undone | Stage::Outdated)
    }

    pub(super) fn set_outdated(&self, outdated: bool) {
        *self.outdated.lock().unwrap_or_else(PoisonError::into_inner) = outdated;
    }

    /// Lets work that runs end. If the import is outdated then, undoes everything unless it was
    /// committed.
    pub(super) async fn leave_outdated(&self) {
        let mut stage = self.stage.lock().await;
        // Held until it is undone, so that no change can come in between.
        let outdated = self.outdated.lock().unwrap_or_else(PoisonError::into_inner);
        if *outdated && matches!(*stage, Stage::Open(_)) {
            // Without its connection the transaction is rolled back.
            *stage = Stage::Outdated;
        }
    }

    /// Never ends. A request that arrives between two statements has no effect, so repeat it.
    async fn ask_to_stop(&self) {
        loop {
            let _ = self.canceller.cancel().await;
            tokio::time::sleep(CANCEL_AGAIN).await;
        }
    }

    /// Counts the idle time from now. Work does this at its end, before others can see that it has
    /// ended.
    pub(super) fn touch(&self) {
        *self.last_used.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
    }

    /// How long nobody has used the import. Zero while something runs.
    pub(super) fn idle(&self) -> Duration {
        match self.stage.try_lock() {
            Ok(_free) => self.last_used.lock().unwrap_or_else(PoisonError::into_inner).elapsed(),
            Err(_) => Duration::ZERO,
        }
    }

    /// Reads the next part, or the end of the file, and sends its rows to Postgres. When the file
    /// is broken there, these are the rows before that place.
    async fn copy(&self, open: &mut Open, part: Option<&[u8]>) -> Result<(), ImportFail> {
        let Open { client, copy, reader, rows, .. } = open;
        let sink = self.step(client.copy_in::<_, Cursor<Vec<u8>>>(&*copy)).await?;
        let mut sink = pin!(sink);
        let mut lines = Lines::default();
        let last = part.is_none().then_some(None);
        let slices = part.unwrap_or_default().chunks(PIECE).map(Some);
        let mut result = Ok(());
        for slice in slices.chain(last) {
            result = match slice {
                Some(slice) => reader.push(slice, |names, row| rows.add(names, row, &mut lines)),
                None => reader.finish(|names, row| rows.add(names, row, &mut lines)),
            };
            let Lines { long, mut end } = mem::take(&mut lines);
            let mut out = Vec::new();
            for (before, text) in long {
                out.extend(before);
                for piece in text.as_bytes().chunks(PIECE) {
                    escape(piece, &mut out);
                    if out.len() >= PIECE {
                        self.step(sink.send(Cursor::new(mem::take(&mut out)))).await?;
                    }
                }
            }
            out.append(&mut end);
            if !out.is_empty() {
                self.step(sink.send(Cursor::new(out))).await?;
            }
            if result.is_err() {
                break;
            }
        }
        // A CSV file may have names but no rows.
        rows.learn(reader.columns());
        self.step(sink.finish()).await?;
        result.map_err(ImportFail::Broken)
    }

    /// Makes sure that the columns and the names of their types are still what the import began
    /// with. The columns then stay so until the end, but others can go on writing.
    async fn keep_table(&self, client: &Client, begun: &Layout) -> Result<(), ImportFail> {
        let now = self
            .step(Layout::read(client, begun.table.clone(), begun.types.clone()))
            .await
            .map_err(unsuitable)?;
        match now == *begun {
            true => Ok(()),
            false => Err(ImportFail::Refused(CHANGED.into())),
        }
    }

    /// Runs one statement, unless the user has cancelled.
    async fn step<T>(
        &self,
        work: impl Future<Output = Result<T, tokio_postgres::Error>>,
    ) -> Result<T, ImportFail> {
        self.go_on()?;
        match self.answer(work).await {
            Some(result) => result.map_err(|e| self.fail(e).into()),
            // `COMMIT` is no step, so Postgres cannot save the rows any more.
            None => {
                let message = format!(
                    "{} {NOT_STOPPED}, so the table may stay locked until it does.",
                    cancelled().message
                );
                Err(PgFail::new(FailKind::Cancelled, message).into())
            }
        }
    }

    /// Waits for Postgres. Returns nothing when it was asked to stop, and did not in time.
    async fn answer<T>(&self, work: impl Future<Output = T>) -> Option<T> {
        let mut given_up = self.given_up.subscribe();
        tokio::select! {
            biased;
            result = work => Some(result),
            _ = given_up.wait_for(|given_up| *given_up) => None,
        }
    }

    fn go_on(&self) -> Result<(), ImportFail> {
        match self.cancelled.load(Ordering::SeqCst) {
            true => Err(cancelled().into()),
            false => Ok(()),
        }
    }

    /// Describes an error, preferring the reason the connection was lost.
    fn fail(&self, e: tokio_postgres::Error) -> PgFail {
        let lost = self.lost.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(reason) = lost.as_ref().filter(|_| e.is_closed()) {
            return PgFail { kind: FailKind::Connection, ..reason.clone() };
        }
        // The code is the same for other limits, and the message has many languages.
        let too_wide = e.as_db_error().and_then(DbError::routine) == Some(TOO_WIDE);
        let mut fail = PgFail::from(e);
        if too_wide {
            fail.message = format!(
                "A row takes more space than Postgres has for one, so nothing was written. That \
                 happens with very many columns, so leave some of them out. ({})",
                fail.message
            );
        }
        if fail.is(&SqlState::UNTRANSLATABLE_CHARACTER)
            && let Some(c) = named_character(&fail.message)
        {
            fail.message = format!(
                "This database cannot store the character {}, so nothing was imported. ({})",
                shown(c),
                fail.message
            );
        }
        if fail.is(&SqlState::T_R_DEADLOCK_DETECTED) {
            fail.message = "The import and another transaction waited for each other, so Postgres \
                            stopped the import. Nothing was written. Try again."
                .into();
        }
        match fail.is(&SqlState::QUERY_CANCELED) && self.cancelled.load(Ordering::SeqCst) {
            true => cancelled(),
            false => fail,
        }
    }
}

fn cancelled() -> PgFail {
    PgFail::new(FailKind::Cancelled, "The import was cancelled, and nothing was written.")
}

/// The character that Postgres describes by its bytes, such as `0xe2 0x82 0xac`. They look the
/// same in every language of the server.
fn named_character(message: &str) -> Option<char> {
    let byte = |word: &str| u8::from_str_radix(word.strip_prefix("0x")?, 16).ok();
    let bytes: Vec<u8> = message.split_whitespace().filter_map(byte).collect();
    std::str::from_utf8(&bytes).ok()?.chars().next()
}

fn shown(c: char) -> String {
    format!("\"{}\" (U+{:04X})", c.escape_debug(), u32::from(c))
}

/// Says which of these names the encoding of the database cannot store, when Postgres said that
/// about one.
fn strange_name<'a>(fail: &PgFail, names: impl IntoIterator<Item = &'a str>) -> Option<String> {
    let message = fail.is(&SqlState::UNTRANSLATABLE_CHARACTER).then_some(&fail.message)?;
    let character = named_character(message)?;
    let name = shorten(names.into_iter().find(|name| name.contains(character))?);
    Some(format!(
        "The name \"{name}\" has the character {}, which this database cannot store.",
        shown(character)
    ))
}

/// Finds a table that exists.
async fn find_table(client: &Client, schema: &str, table: &str) -> Result<TableMeta, ImportFail> {
    let found = catalog::table_meta(client, schema, table).await;
    found.map_err(|fail| match strange_name(&fail, [schema, table]) {
        Some(message) => ImportFail::Refused(message),
        None => fail.into(),
    })
}

/// Says which table was meant when somebody else keeps it locked.
fn locked(mut fail: ImportFail, table: &str) -> ImportFail {
    if let ImportFail::Pg(pg) = &mut fail
        && pg.is(&SqlState::LOCK_NOT_AVAILABLE)
    {
        pg.message = format!(
            "Another session keeps the table {table} locked, so the import did not begin. Try \
             again when that session is done. ({})",
            pg.message
        );
    }
    fail
}

/// Recognizes the errors of a statement that does not suit the table any more.
fn unsuitable(fail: ImportFail) -> ImportFail {
    let ImportFail::Pg(pg) = &fail else { return fail };
    // The class 42 has the mistakes in a statement, and this one had none when the import began.
    let mistake = pg.sqlstate.as_deref().is_some_and(|state| state.starts_with("42"));
    // Rules and policies that go round in circles are not a matter of when.
    let other = [SqlState::INSUFFICIENT_PRIVILEGE, SqlState::INVALID_OBJECT_DEFINITION];
    let changed = (mistake && !other.iter().any(|state| pg.is(state)))
        || pg.is(&SqlState::INVALID_SCHEMA_NAME)
        // Some views take no rows.
        || pg.is(&SqlState::OBJECT_NOT_IN_PREREQUISITE_STATE);
    match changed {
        true => ImportFail::Refused(format!("{CHANGED} ({})", pg.message)),
        false => fail,
    }
}

fn no_table(kind: &str) -> String {
    format!("Rows cannot be imported into a {kind}.")
}

/// Refuses what no table can take.
fn check_choice(request: &Request) -> Result<(), ImportFail> {
    create::check_choice(request).map_err(ImportFail::Refused)?;
    if request.columns.is_empty() {
        return Err(ImportFail::Refused("Choose at least one column.".into()));
    }
    let (mut from, mut to) = (HashSet::new(), HashSet::new());
    for column in &request.columns {
        let twice = |name, of| format!("The column {name} of the {of} was chosen twice.");
        if !to.insert(&column.to) {
            return Err(ImportFail::Refused(twice(&column.to, "table")));
        }
        if !from.insert(&column.from) {
            return Err(ImportFail::Refused(twice(&column.from, "file")));
        }
    }
    Ok(())
}

/// Which table a name means, and the place, type and length or precision of the chosen columns, and
/// of what the names of their types mean.
///
/// Postgres tells all of this about a statement that it has not run. Unlike the catalogs, that is
/// always the present state, even in a transaction that sees only what was there when it began.
/// It also needs no right to read the table, and locks it until the transaction ends.
///
/// For a domain it is the type behind it. That is enough, because the values are read as that type,
/// and one that another domain refuses is an error and not a loss.
#[derive(PartialEq, Eq)]
struct Layout {
    /// Asks for the columns.
    table: String,
    /// Asks what the names of their types mean. This has to be a statement of its own, because one
    /// can return 1,664 values, and a table can have 1,600 columns.
    types: String,
    found: Vec<Found>,
    named: Vec<Found>,
}

/// The table, the place in it, the type, and its length or precision.
type Found = (Option<u32>, Option<i16>, u32, i32);

impl Layout {
    /// The questions about a table that does not exist yet.
    fn of_new(table: &str, targets: &[Target]) -> Layout {
        let names = targets.iter().map(|target| &*target.to);
        let (table, types) = (Layout::columns(table, names), Layout::types(targets));
        Layout { table, types, found: Vec::new(), named: Vec::new() }
    }

    /// Asks for these columns of a table. A view has no `tableoid`.
    fn columns<'a>(table: &str, names: impl Iterator<Item = &'a str>) -> String {
        let names: String = names.map(|name| format!(", {}", quote(name))).collect();
        format!("SELECT tableoid{names} FROM {table}")
    }

    /// Asks for the types that the `INSERT` names.
    fn types(targets: &[Target]) -> String {
        let types = targets.iter().map(|target| format!("NULL::{}", target.exact_type));
        format!("SELECT {}", types.collect::<Vec<_>>().join(", "))
    }

    async fn read(
        client: &Client,
        table: String,
        types: String,
    ) -> Result<Layout, tokio_postgres::Error> {
        let found = Layout::ask(client, &table).await?;
        let named = Layout::ask(client, &types).await?;
        Ok(Layout { table, types, found, named })
    }

    async fn ask(client: &Client, sql: &str) -> Result<Vec<Found>, tokio_postgres::Error> {
        let statement = match client.prepare(sql).await {
            Ok(statement) => statement,
            // The name of a type was not found. The transaction began before that type was made,
            // so this is not the table of then.
            Err(e) if e.as_db_error().is_none() && !e.is_closed() && !client.is_closed() => {
                return Ok(Vec::new());
            }
            Err(e) => return Err(e),
        };
        let columns = statement.columns().iter().map(|column| {
            let kind = column.type_().oid();
            (column.table_oid(), column.column_id(), kind, column.type_modifier())
        });
        Ok(columns.collect())
    }

    /// Whether each column has the type that is meant by the name that the `INSERT` uses for it.
    fn agrees(&self) -> bool {
        let kind = |&(_, _, kind, modifier): &Found| (kind, modifier);
        self.found.iter().skip(1).map(kind).eq(self.named.iter().map(kind))
    }
}

struct Described {
    plan: Plan,
    layout: Layout,
    targets: Vec<Target>,
    quick: bool,
    /// Says which column every new row needs, when it was not chosen, or why the table cannot be
    /// created.
    lacks: Option<String>,
}

/// Reads what the import needs to know about the table, in a transaction of its own.
async fn describe(client: &Client, request: &Request) -> Result<Described, ImportFail> {
    // Without a search path, Postgres writes the names of types in full.
    // What is read after the table was locked must be as new as the lock.
    begin_unlimited(client, "BEGIN READ ONLY ISOLATION LEVEL READ COMMITTED").await?;
    let settings = "SET LOCAL search_path = ''; SET LOCAL lock_timeout = '3s';
                    SET LOCAL statement_timeout = '30s'";
    client.batch_execute(settings).await?;
    let described = match request.create {
        true => create::describe(client, request).await?,
        false => describe_existing(client, request).await?,
    };
    client.batch_execute("COMMIT").await?;
    Ok(described)
}

async fn describe_existing(client: &Client, request: &Request) -> Result<Described, ImportFail> {
    let meta = find_table(client, &request.schema, &request.table).await?;
    if meta.kind != "table" {
        return Err(ImportFail::Refused(no_table(meta.kind)));
    }
    for column in &request.columns {
        let found = edit::find(&meta, &column.to).map_err(ImportFail::Refused)?;
        if !found.writable {
            let message = format!("Postgres sets the column {} itself.", column.to);
            return Err(ImportFail::Refused(message));
        }
    }
    // Nobody can change the columns from here to the end of this transaction.
    let names = request.columns.iter().map(|column| &*column.to);
    let table = Layout::columns(&edit::target(&meta), names);
    if Layout::ask(client, &table).await?.first().and_then(|found| found.0) != Some(meta.oid) {
        return Err(ImportFail::Refused(CHANGED.into()));
    }
    let shapes = shapes(client, meta.oid).await?;
    let state = State::read(client, meta.oid).await?;
    let affects = match request.existing {
        Existing::Replace => affected(client, meta.oid).await?,
        Existing::Keep | Existing::Match { .. } => Vec::new(),
    };
    let chosen: Vec<&str> = request.columns.iter().map(|column| column.to.as_str()).collect();
    let quick = can_check_quickly(client).await?;
    let typed = !matches!(request.format, Format::Csv(_));
    // A trigger can still set a value, and a rule can do anything with a row.
    let required = |column: &Mapped| {
        !state.skips_new
            && !state.has_insert_rule
            && edit::find(&meta, &column.to).is_ok_and(|found| !found.nullable)
    };
    let target = |column: &Mapped| {
        let shape = shapes.iter().find(|shape| shape.column == column.to);
        let shape = shape.ok_or_else(|| format!("The table has no column {}.", column.to))?;
        if !shape.allowed {
            return Err(format!("This role may not insert into the column {}.", column.to));
        }
        if let Some(schema) = &shape.closed {
            return Err(format!(
                "This role may not use the schema of the type of the column {}, which an import \
                 needs. Ask for the USAGE privilege on the schema {schema}.",
                column.to
            ));
        }
        Ok(Target {
            from: column.from.clone(),
            to: column.to.clone(),
            type_name: shape.type_name.clone(),
            exact_type: format!("{}{}", shape.schema, shape.type_name),
            // A CSV file holds JSON and arrays as Postgres writes them.
            json: typed && shape.json.is_some(),
            list: shape.delimiter.filter(|_| typed),
            json_type: shape.json.filter(|_| shape.delimiter.is_none()),
            unlimited: shape.unlimited,
            is_list: shape.delimiter.is_some(),
            unrounded: shape.unrounded,
            required: required(column),
            guessed: None,
            place: None,
        })
    };
    let targets = request.columns.iter().map(target).collect::<Result<Vec<_>, _>>();
    let targets = targets.map_err(ImportFail::Refused)?;
    // The `INSERT` names these types, and a name can be given to another domain.
    let layout = Layout::read(client, table, Layout::types(&targets)).await?;
    if !layout.agrees() {
        return Err(ImportFail::Refused(CHANGED.into()));
    }
    request.existing.check(&chosen, &state).map_err(ImportFail::Refused)?;
    let lacks = state.needed.iter().find(|name| !chosen.contains(&name.as_str())).map(|name| {
        format!("Every new row needs a value for the column {name}, but none was chosen.")
    });
    let plan = Plan::new(request.existing.clone(), &meta, &state, affects, &targets);
    Ok(Described { plan, layout, targets, quick, lacks })
}

/// Whether this Postgres has functions that check a value. They are new in Postgres 16.
async fn can_check_quickly(client: &Client) -> Result<bool, tokio_postgres::Error> {
    let sql = "SELECT pg_catalog.to_regprocedure('pg_catalog.pg_input_is_valid(text, text)') \
               IS NOT NULL";
    Ok(client.query_typed(sql, &[]).await?.first().is_some_and(|row| row.get(0)))
}

/// How the values of a column are written.
struct Shape {
    column: String,
    /// The type of the column, with its length or precision.
    type_name: String,
    /// What must stand before the name of the type, so that no search path can change it.
    schema: &'static str,
    /// Whether this role may insert into the column.
    allowed: bool,
    /// The schema of the type, when this role may not use it. An INSERT of a literal works even
    /// then, but nothing can name the type.
    closed: Option<String>,
    /// What stands between two elements, when the type is an array.
    delimiter: Option<char>,
    /// `json` or `jsonb`, when that is behind the type or behind that of the elements.
    json: Option<&'static str>,
    /// The type that keeps every text, when Postgres can shorten one for this type without an
    /// error. It drops spaces at the end for `varchar`, and anything for `name` and `"char"`.
    unlimited: Option<&'static str>,
    /// The type that keeps every number as it is, when this one can have a limit for decimals.
    unrounded: Option<&'static str>,
}

/// Looks behind domains, for every column of a table.
///
/// Without a search path, `format_type` names the schema of every type that is not built in. Of the
/// others, some are written in words that always mean the built-in one, such as `interval year`.
/// The rest are plain names.
async fn shapes(client: &Client, table: u32) -> Result<Vec<Shape>, tokio_postgres::Error> {
    let sql = "
        WITH RECURSIVE step AS (
            SELECT a.attnum, a.atttypid AS type, false AS list
            FROM pg_catalog.pg_attribute a
            WHERE a.attrelid = $1 AND a.attnum > 0 AND NOT a.attisdropped
            UNION ALL
            SELECT s.attnum, CASE t.typtype WHEN 'd' THEN t.typbasetype ELSE t.typelem END,
                   s.list OR t.typtype <> 'd'
            FROM step s JOIN pg_catalog.pg_type t ON t.oid = s.type
            WHERE t.typtype = 'd' OR (t.typcategory = 'A' AND t.typelem <> 0 AND NOT s.list)
        )
        SELECT a.attname::text, pg_catalog.has_column_privilege($1, a.attnum, 'INSERT'),
               s.list, t.typdelim::text, t.oid,
               EXISTS (SELECT FROM pg_catalog.pg_type b
                       WHERE b.typnamespace = 'pg_catalog'::pg_catalog.regnamespace
                         AND pg_catalog.quote_ident(b.typname) =
                             pg_catalog.rtrim(pg_catalog.format_type(a.atttypid, a.atttypmod), '[]')),
               pg_catalog.format_type(a.atttypid, a.atttypmod),
               (SELECT n.nspname::text
                FROM pg_catalog.pg_type o JOIN pg_catalog.pg_namespace n ON n.oid = o.typnamespace
                WHERE o.oid = a.atttypid AND NOT pg_catalog.has_schema_privilege(n.oid, 'USAGE'))
        FROM step s
        JOIN pg_catalog.pg_attribute a ON a.attrelid = $1 AND a.attnum = s.attnum
        JOIN pg_catalog.pg_type t ON t.oid = s.type
        WHERE t.typtype <> 'd' AND (s.list OR t.typcategory <> 'A' OR t.typelem = 0)";
    let rows = client.query_typed(sql, &[(&table, Type::OID)]).await?;
    let shape = |row: &tokio_postgres::Row| {
        let (list, oid): (bool, u32) = (row.get(2), row.get(4));
        let is = |types: &[Type]| types.iter().any(|kind| kind.oid() == oid);
        let numeric = if list { "pg_catalog.numeric[]" } else { "pg_catalog.numeric" };
        let unlimited = if list { "pg_catalog.text[]" } else { "pg_catalog.text" };
        Shape {
            column: row.get(0),
            allowed: row.get(1),
            delimiter: row.get::<_, &str>(3).chars().next().filter(|_| list),
            json: match oid {
                _ if is(&[Type::JSON]) => Some("pg_catalog.json"),
                _ if is(&[Type::JSONB]) => Some("pg_catalog.jsonb"),
                _ => None,
            },
            unlimited: is(&[Type::VARCHAR, Type::NAME, Type::CHAR]).then_some(unlimited),
            unrounded: is(&[Type::NUMERIC]).then_some(numeric),
            schema: if row.get(5) { "pg_catalog." } else { "" },
            type_name: row.get(6),
            closed: row.get(7),
        }
    };
    Ok(rows.iter().map(shape).collect())
}

/// Runs the statement `begin`, and turns off the time limits of the server for this transaction,
/// because Rustgres has its own. Both go in one message, so that no limit can end the transaction
/// between them.
async fn begin_unlimited(client: &Client, begin: &str) -> Result<(), tokio_postgres::Error> {
    // The last of these is new in Postgres 17.
    let sql = format!(
        "{begin};
         SELECT pg_catalog.set_config(name, '0', true) FROM pg_catalog.pg_settings
         WHERE name OPERATOR(pg_catalog.=) ANY (ARRAY['statement_timeout',
             'idle_in_transaction_session_timeout', 'transaction_timeout']::pg_catalog.text[])"
    );
    client.batch_execute(&sql).await
}

/// Opens the transaction of the import with the statement `begin`, and makes its temporary table.
/// Default privileges can take the rights on it away, but its owner can always have them back.
async fn begin_transaction(client: &Client, begin: &str) -> Result<(), ImportFail> {
    begin_unlimited(client, begin).await?;
    let right =
        "SELECT pg_catalog.has_database_privilege(pg_catalog.current_database(), 'TEMPORARY')";
    let allowed = client.query_typed(right, &[]).await?.first().is_some_and(|row| row.get(0));
    let create = "CREATE TEMPORARY TABLE rustgres_import
                      (\"row\" bigint, line bigint, data pg_catalog.json) ON COMMIT DROP;
                  GRANT ALL ON pg_temp.rustgres_import TO CURRENT_USER";
    client.batch_execute(create).await.map_err(|e| {
        let mut fail = PgFail::from(e);
        if !allowed && fail.is(&SqlState::INSUFFICIENT_PRIVILEGE) {
            fail.message = "This role may not create temporary tables, which an import needs. Ask \
                            for the TEMPORARY privilege on the database."
                .into();
        }
        ImportFail::Pg(fail)
    })
}

/// A temporary table is read in the order in which it was written, so that generated keys follow
/// the file.
fn insert_sql(table: &str, targets: &[Target]) -> String {
    let names: Vec<String> = targets.iter().map(|target| quote(&target.to)).collect();
    let values: Vec<String> =
        (1..).zip(targets).map(|(n, target)| target.value(&format!("r.c{n}"))).collect();
    let columns = (1..).zip(targets).map(|(n, target)| (format!("c{n}"), target.read_as()));
    format!(
        "INSERT INTO {table} ({})\nSELECT {}\nFROM {STAGE} AS i\nCROSS JOIN LATERAL {}",
        names.join(", "),
        values.join(", "),
        record("i.data", "r", columns)
    )
}

/// Reads a JSON object as a row with these columns and types.
fn record<'a>(data: &str, name: &str, columns: impl Iterator<Item = (String, &'a str)>) -> String {
    let columns: Vec<String> = columns.map(|(column, kind)| format!("{column} {kind}")).collect();
    format!("pg_catalog.json_to_record({data}) AS {name}({})", columns.join(", "))
}

/// One chosen column.
struct Target {
    from: String,
    to: String,
    /// In full, with its length or precision, as people read it.
    type_name: String,
    /// The same, for use in a statement.
    exact_type: String,
    /// Whether the column, or the elements of its arrays, hold JSON that a text must be made into.
    json: bool,
    /// What stands between two elements, when a list becomes an array.
    list: Option<char>,
    /// `json` or `jsonb`, when that is behind the type.
    json_type: Option<&'static str>,
    /// Whether the type is an array.
    is_list: bool,
    /// The type that keeps every text, when Postgres can shorten one for this type.
    unlimited: Option<&'static str>,
    /// The type that keeps every number as it is, when this type is made of numbers.
    unrounded: Option<&'static str>,
    /// Whether NULL is refused for sure. What a domain says about it is asked only before the check.
    required: bool,
    /// The type of a new column. It was suggested for the first rows, so later ones have to be
    /// written in the same way.
    guessed: Option<Kind>,
    /// Which column of the file it is, once that is known.
    place: Option<usize>,
}

impl Target {
    /// The type for `json_to_record`. That would take a text for a JSON string when the type is
    /// JSON, so such a text is read afterwards.
    fn read_as(&self) -> &str {
        if self.json_type.is_some() { "pg_catalog.text" } else { &self.exact_type }
    }

    /// The value of the column, from what `json_to_record` returned.
    fn value(&self, read: &str) -> String {
        match self.json_type {
            // A superuser can replace the cast from a text, but not the one to a domain.
            Some(json) => {
                let value = format!("{json}_in(pg_catalog.textout({read}))");
                if self.exact_type == json {
                    value
                } else {
                    format!("{value}::{}", self.exact_type)
                }
            }
            None => read.to_owned(),
        }
    }

    /// The text that Postgres reads as this value. Fails when it cannot store it.
    fn text(&self, value: Value) -> Result<Option<String>, String> {
        let text = match (value, self.list) {
            (Value::Null | Value::Missing, _) => return Ok(None),
            (Value::Json(list), Some(delimiter)) if list.starts_with('[') => {
                let mut out = String::new();
                self.array(&list, delimiter, 1, &mut out)?;
                out
            }
            (Value::Json(_), Some(_)) => {
                return Err("A JSON object cannot become an array.".into());
            }
            // An array that was written as a text, as Postgres does.
            (Value::Text(text), Some(_)) => text,
            (value, _) => self.plain(value),
        };
        match self.guessed.and_then(|kind| kind.refuses(&text)) {
            Some(message) => Err(message.into()),
            None => Ok(Some(text)),
        }
    }

    fn plain(&self, value: Value) -> String {
        match value {
            Value::Text(text) if self.json => serde_json::json!(text).to_string(),
            Value::Text(text) | Value::Number(text) | Value::Json(text) => text,
            Value::Bool(value) => value.to_string(),
            Value::Null | Value::Missing => "NULL".to_owned(),
        }
    }

    /// Writes a JSON list as an array.
    fn array(
        &self,
        list: &str,
        delimiter: char,
        dimension: usize,
        out: &mut String,
    ) -> Result<(), String> {
        if dimension > MAX_DIMENSIONS {
            return Err(format!("An array of Postgres has at most {MAX_DIMENSIONS} dimensions."));
        }
        out.push('{');
        let start = out.len();
        each_item(&self.from, list, |item| {
            if out.len() > start {
                out.push(delimiter);
            }
            match item {
                Value::Null => out.push_str("NULL"),
                Value::Number(number) => out.push_str(&number),
                Value::Json(list) if list.starts_with('[') && !self.json => {
                    self.array(&list, delimiter, dimension + 1, out)?;
                }
                item => {
                    out.push('"');
                    for c in self.plain(item).chars() {
                        if matches!(c, '"' | '\\') {
                            out.push('\\');
                        }
                        out.push(c);
                    }
                    out.push('"');
                }
            }
            Ok(())
        })?;
        // Postgres would either refuse this or forget the lists around it.
        if out.len() == start && dimension > 1 {
            return Err("A list that holds an empty list cannot become an array.".into());
        }
        out.push('}');
        Ok(())
    }
}

/// Turns the rows of the file into lines for `COPY`.
struct Rows {
    /// In the order of the columns of the temporary table.
    targets: Vec<Target>,
    /// Whether all names come before the first row.
    header: bool,
    /// The key, when JSON objects update rows. Each must then have all names, because updating
    /// would clear the column of a missing one. A CSV file has a name for every row or for none.
    updates: Option<Vec<String>>,
    seen: HashSet<String>,
    /// How many names of the file were looked at.
    known: usize,
    /// Which columns nobody has seen, and how many rows have a value for each.
    unexpected: Vec<(usize, Unexpected)>,
    read: u64,
    problems: Problems,
    /// How many mistakes are listed.
    limit: usize,
}

impl Rows {
    /// How many rows are in the temporary table, once the invalid ones are gone.
    fn valid(&self) -> u64 {
        self.read - self.problems.rows
    }

    fn add(&mut self, names: &[String], row: Row, lines: &mut Lines) {
        self.learn(names);
        let Row { number, line, values } = row;
        self.read = number;
        let mut values = match values {
            Ok(values) => values,
            Err(message) => {
                return self.problems.add(number, line, &[(None, message)], self.limit);
            }
        };
        let mut mistakes = Vec::new();
        let mut texts = Vec::with_capacity(self.targets.len());
        for (n, target) in (1..).zip(&self.targets) {
            // Nothing else needs the value.
            let value = target.place.and_then(|place| values.get_mut(place));
            let value = value.map_or(Value::Missing, |value| mem::replace(value, Value::Null));
            if let Some(key) = self.updates.as_ref().filter(|_| value == Value::Missing) {
                let why = match key.contains(&target.to) {
                    true => "which is needed to find the row to update.",
                    false => "and updating would clear it. Write null to do that.",
                };
                let message = format!("The row has no \"{}\", {why}", shorten(&target.from));
                mistakes.push((target.place, (Some(&*target.from), message)));
                continue;
            }
            match target.text(value) {
                // A name that is left out is NULL.
                Ok(None) => {}
                Ok(Some(text)) => texts.push((n, text)),
                Err(message) => {
                    mistakes.push((target.place, (Some(&*target.from), message)));
                }
            }
        }
        if !mistakes.is_empty() {
            // In the order of the file, as the check lists them.
            mistakes.sort_by_key(|(place, _)| *place);
            let mistakes: Vec<_> = mistakes.into_iter().map(|(_, mistake)| mistake).collect();
            return self.problems.add(number, line, &mistakes, self.limit);
        }
        lines.add(number, line, texts);
        for (place, unexpected) in &mut self.unexpected {
            let value = values.get(*place).unwrap_or(&Value::Missing);
            let has_value = !matches!(value, Value::Null | Value::Missing);
            unexpected.rows += u64::from(has_value);
        }
    }

    /// Finds out where the chosen columns are. A JSON file can have new names in any row.
    fn learn(&mut self, names: &[String]) {
        for (place, name) in names.iter().enumerate().skip(self.known) {
            if let Some(target) = self.targets.iter_mut().find(|target| target.from == *name) {
                target.place = Some(place);
            } else if !self.seen.contains(name) {
                self.unexpected.push((place, Unexpected { name: name.clone(), rows: 0 }));
            }
        }
        self.known = names.len();
    }

    fn check_names(&self) -> Result<(), ImportFail> {
        match self.targets.iter().find(|target| target.place.is_none()) {
            Some(Target { from, .. }) => {
                Err(ImportFail::Refused(format!("The file has no column \"{from}\".")))
            }
            None => Ok(()),
        }
    }

    fn unexpected(&mut self) -> Vec<Unexpected> {
        mem::take(&mut self.unexpected).into_iter().map(|(_, unexpected)| unexpected).collect()
    }
}

/// Lines for `COPY`, in which long texts are not escaped yet.
#[derive(Default)]
struct Lines {
    /// Each long text, after what comes before it.
    long: Vec<(Vec<u8>, String)>,
    end: Vec<u8>,
}

impl Lines {
    /// Adds a row, with the number of the column for each text.
    fn add(&mut self, number: u64, line: u64, texts: Vec<(usize, String)>) {
        // Writing to memory cannot fail.
        let _ = write!(self.end, "{number}\t{line}\t{{");
        let mut comma = "";
        for (n, text) in texts {
            let _ = write!(self.end, "{comma}\"c{n}\":\"");
            match text.len() > LONG {
                true => self.long.push((mem::take(&mut self.end), text)),
                false => escape(text.as_bytes(), &mut self.end),
            }
            self.end.push(b'"');
            comma = ",";
        }
        self.end.extend(b"}\n");
    }
}

/// Writes a text inside a JSON string, and so that `COPY` reads it unchanged. `COPY` takes one of
/// two backslashes away.
fn escape(text: &[u8], out: &mut Vec<u8>) {
    for &byte in text {
        match byte {
            b'"' => out.extend(br#"\\""#),
            b'\\' => out.extend(br"\\\\"),
            b'\n' => out.extend(br"\\n"),
            b'\r' => out.extend(br"\\r"),
            b'\t' => out.extend(br"\\t"),
            0..=0x1f => {
                let _ = write!(out, "\\\\u{byte:04x}");
            }
            _ => out.push(byte),
        }
    }
}
