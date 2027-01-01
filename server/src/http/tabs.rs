use super::{
    catalog::client_with,
    connections::{follow, resolve},
};
use crate::{
    AppState,
    error::ApiError,
    pg::{
        catalog::{self, TableMeta},
        connect::ConnConfig,
        edit::{self, ApplyFail, Change, EditSql, Sort},
        event::{Cell, ColumnInfo, End, Event, FailKind, PgFail, Styles, Tx},
        export::{Choices, Encoder, Format, Target},
        exports::{Download, Exported, NotBegun, Order, Part, ended},
        refine::Refinement,
        registry::Turn,
        session::{Options, RowCells, Session, expired},
    },
    sql,
    store::{EditorTab, HistoryStatus, NewHistory, SaveTab, Store},
};
use axum::{
    Json,
    body::Body,
    extract::{Path, Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{convert::Infallible, sync::Arc};
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinHandle,
};

/// Events waiting for a slow browser.
const QUEUE: usize = 64;

type Result<T> = std::result::Result<T, ApiError>;

#[derive(Serialize)]
pub struct TabInfo {
    #[serde(flatten)]
    tab: EditorTab,
    /// The transaction state of the tab's session, when it has one.
    tx: Tx,
}

pub async fn list(State(app): State<AppState>) -> Result<Json<Vec<TabInfo>>> {
    let tabs = app.with_store(|store| Ok(store.list_tabs()?)).await?;
    let info = |tab: EditorTab| TabInfo {
        tx: app.sessions.get(&tab.id).map_or(Tx::Auto, |session| session.tx()),
        tab,
    };
    Ok(Json(tabs.into_iter().map(info).collect()))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TabForm {
    connection_id: String,
    title: String,
    sql: String,
    position: i64,
    revision: i64,
}

pub async fn save(
    State(app): State<AppState>,
    Path(id): Path<String>,
    Json(form): Json<TabForm>,
) -> Result<Response> {
    let valid = |c: char| c.is_ascii_alphanumeric() || c == '-';
    if id.len() > 64 || !id.chars().all(valid) {
        return Err(ApiError::invalid("The tab id is not valid."));
    }
    let tab = EditorTab {
        id,
        connection_id: form.connection_id,
        title: form.title,
        sql: form.sql.into(),
        position: form.position,
        revision: form.revision,
    };
    Ok(match app.with_store(move |store| Ok(store.save_tab(&tab)?)).await? {
        SaveTab::Saved { revision } => Json(json!({ "revision": revision })).into_response(),
        SaveTab::Conflict { current } => {
            let message = "This tab was changed in another window.";
            let error = json!({ "code": "conflict", "message": message });
            let body = json!({ "error": error, "current": current });
            (StatusCode::CONFLICT, Json(body)).into_response()
        }
    })
}

pub async fn delete(State(app): State<AppState>, Path(id): Path<String>) -> Result<StatusCode> {
    app.sessions.close(&id).await;
    app.with_store(move |store| Ok(store.delete_tab(&id)?)).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Returns the tab's session, opened with settings that were read after `asked` was taken. One that
/// was lost opens again only when `allowed`.
async fn open(
    app: &AppState,
    asked: Turn,
    tab: &str,
    connection: &str,
    config: &ConnConfig,
    allowed: bool,
) -> Result<Arc<Session>> {
    let session = app.sessions.reopen(asked, tab, connection, config, allowed).await?;
    follow(app, connection).await?;
    Ok(session)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Run {
    connection_id: String,
    script: String,
    #[serde(default)]
    options: Options,
}

pub async fn run(
    State(app): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Run>,
) -> Result<Response> {
    let asked = app.sessions.ask();
    let config = resolve(&app, &body.connection_id).await?;
    let session =
        open(&app, asked, &id, &body.connection_id, &config, body.options.reconnect).await?;
    let Run { connection_id, script, options } = body;
    let history = Recorder { store: app.store.clone(), connection_id, running: None, last: None };
    let (sender, receiver) = mpsc::channel(QUEUE);
    tokio::spawn(async move {
        let statements = sql::split(&script);
        let release = async {
            if statements.iter().any(|statement| sql::needs_table_alone(&statement.text)) {
                app.sessions.release_results(&id, &config).await;
            }
        };
        session.run_after(release, &script, options, sender).await;
    });
    Ok(stream(receiver, Some(history)))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Refine {
    connection_id: String,
    statement: String,
    #[serde(flatten)]
    how: Refinement,
    #[serde(default)]
    options: Options,
}

/// Runs a query again, sorted and filtered. The history keeps only what the user wrote.
pub async fn refine(
    State(app): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Refine>,
) -> Result<Response> {
    let asked = app.sessions.ask();
    let config = resolve(&app, &body.connection_id).await?;
    let session =
        open(&app, asked, &id, &body.connection_id, &config, body.options.reconnect).await?;
    let (sender, receiver) = mpsc::channel(QUEUE);
    tokio::spawn(async move {
        session.refine(&body.statement, body.how, body.options, sender).await;
    });
    Ok(stream(receiver, None))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Table {
    connection_id: String,
    schema: String,
    table: String,
}

impl Table {
    /// Reads the table's description afresh, and says why it cannot be edited, if so.
    async fn meta(&self, app: &AppState) -> Result<(ConnConfig, TableMeta, Option<String>)> {
        let config = resolve(app, &self.connection_id).await?;
        let client = client_with(app, &self.connection_id, &config).await?;
        let meta = catalog::table_meta(&client, &self.schema, &self.table).await?;
        let reason = edit::not_editable(&meta, config.read_only);
        Ok((config, meta, reason))
    }
}

#[derive(Deserialize)]
pub struct OpenTable {
    #[serde(flatten)]
    table: Table,
    filter: Option<String>,
    sort: Option<Sort>,
}

/// Streams a table's rows, after an event that describes the table.
pub async fn table(
    State(app): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<OpenTable>,
) -> Result<Response> {
    let asked = app.sessions.ask();
    let (config, meta, reason) = body.table.meta(&app).await?;
    let editable = reason.is_none();
    // The column may be gone since the page showed it. An error would keep the page from the rows for
    // as long as it asks for this, and the description tells it which columns there are.
    let sort = body.sort.as_ref().filter(|s| meta.columns.iter().any(|c| c.name == s.column));
    let sql = edit::select_sql(&meta, editable, body.filter.as_deref(), sort)
        .map_err(ApiError::invalid)?;
    let fills = meta.columns.iter().map(|column| column.fill).collect();
    let session = open(&app, asked, &id, &body.table.connection_id, &config, true).await?;
    let (sender, receiver) = mpsc::channel(QUEUE);
    tokio::spawn(async move {
        let event = Event::Table { editable, reason, meta: Box::new(meta) };
        if sender.send(event).await.is_ok() {
            session.browse(sql, usize::from(editable), fills, sender).await;
        }
    });
    Ok(stream(receiver, None))
}

#[derive(Deserialize)]
pub struct Edits {
    #[serde(flatten)]
    table: Table,
    changes: Vec<Change>,
    /// Stands for the statements that the user has seen, and for where they go. Only needed to apply them.
    #[serde(default)]
    digest: String,
}

impl Edits {
    async fn script(&self, app: &AppState) -> Result<(ConnConfig, TableMeta, EditSql)> {
        let (config, meta, reason) = self.table.meta(app).await?;
        if let Some(reason) = reason {
            return Err(ApiError::invalid(reason));
        }
        let script = edit::edit_sql(&meta, &self.changes).map_err(ApiError::invalid)?;
        Ok((config, meta, script))
    }
}

pub async fn preview_edits(
    State(app): State<AppState>,
    Json(edits): Json<Edits>,
) -> Result<Json<Value>> {
    let (config, _, script) = edits.script(&app).await?;
    let digest = digests(&config, &script.statements).concat();
    Ok(Json(json!({ "digest": digest, "sql": script.statements, "place": config.place() })))
}

/// Of the database, and of the statements.
fn digests(config: &ConnConfig, sql: &[String]) -> [String; 2] {
    [edit::digest(&config.target()), edit::digest(sql)]
}

pub async fn apply_edits(
    State(app): State<AppState>,
    Path(id): Path<String>,
    Json(edits): Json<Edits>,
) -> Result<Response> {
    let asked = app.sessions.ask();
    let (config, meta, script) = edits.script(&app).await?;
    let [target, statements] = digests(&config, &script.statements);
    let conflict = |code, message: String| Err(ApiError::new(StatusCode::CONFLICT, code, message));
    // New rows would be written there as well.
    if edits.digest.len() == target.len() + statements.len() && !edits.digest.starts_with(&target) {
        let message = format!(
            "Nothing was applied, because this connection now leads elsewhere than when you reviewed \
             the changes: to {}. Reload the rows first.",
            config.place()
        );
        return conflict("target_changed", message);
    }
    if edits.digest != target + &statements {
        let message = "The changes no longer match the SQL that was reviewed. Review them again.";
        return conflict("sql_changed", message.to_owned());
    }
    let session = open(&app, asked, &id, &edits.table.connection_id, &config, true).await?;
    let applied = to_the_end(async move {
        let result = session.apply(&script).await;
        let Err(ApplyFail::Conflict { index }) = result else { return (result, false) };
        let misread = match edit::misread(&meta, &edits.changes[index]) {
            Some(query) => session.finds(&query).await,
            None => false,
        };
        (result, misread)
    })
    .await;
    let unknown = |error| ApiError { code: "apply_unknown", ..error };
    // It is an error of its own only when the work broke off, and nobody knows where.
    let (applied, misread) = applied.map_err(unknown)?;
    let (index, error) = match applied {
        Ok(()) => return Ok(StatusCode::NO_CONTENT.into_response()),
        Err(ApplyFail::Error { index, error }) => (index, ApiError::from(*error)),
        Err(ApplyFail::Unknown { error }) => (None, unknown((*error).into())),
        Err(ApplyFail::Conflict { index }) if misread => {
            let message = "Nothing was applied. Nobody has changed this row, but Postgres reads its \
                           key as another value than the one it was written from. That comes from \
                           the settings extra_float_digits, DateStyle or TimeZone. Change this row \
                           with SQL.";
            (Some(index), ApiError::new(StatusCode::CONFLICT, "key_misread", message))
        }
        Err(ApplyFail::Conflict { index }) => {
            let message = "Nothing was applied. This row was changed, deleted or moved after you \
                           read it, or a rule or trigger skipped it.";
            (Some(index), ApiError::new(StatusCode::CONFLICT, "row_conflict", message))
        }
    };
    let status = error.status;
    let mut body = error.body();
    body["index"] = json!(index);
    Ok((status, Json(body)).into_response())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Explain {
    connection_id: String,
    statement: String,
    analyze: bool,
    #[serde(default)]
    options: Options,
}

pub async fn explain(
    State(app): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Explain>,
) -> Result<Json<Value>> {
    let asked = app.sessions.ask();
    let config = resolve(&app, &body.connection_id).await?;
    let session =
        open(&app, asked, &id, &body.connection_id, &config, body.options.reconnect).await?;
    let (mut reply, plan) = oneshot::channel();
    tokio::spawn(async move {
        let plan = session.explain(&body.statement, body.analyze, reply.closed()).await;
        let _ = reply.send(plan);
    });
    let plan = plan.await.map_err(|e| ApiError::internal(e.to_string()))??;
    Ok(Json(json!({ "plan": plan })))
}

/// Finishes work on a connection even when the browser disconnects, which drops the request's own
/// future. Work that stops halfway can leave a transaction open that the session does not know of.
pub(super) async fn to_the_end<T: Send + 'static>(
    work: impl Future<Output = T> + Send + 'static,
) -> Result<T> {
    tokio::spawn(work).await.map_err(|e| ApiError::internal(e.to_string()))
}

/// Opens the tab's session without running anything.
pub async fn connect(
    State(app): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Connect>,
) -> Result<StatusCode> {
    let asked = app.sessions.ask();
    let config = resolve(&app, &body.connection_id).await?;
    open(&app, asked, &id, &body.connection_id, &config, true).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Connect {
    connection_id: String,
}

#[derive(Deserialize)]
pub struct Script {
    script: String,
}

/// Finds the statements in a script, so the editor needs no splitter of its own. Those that can
/// destroy a lot of data say how.
pub async fn split(Json(body): Json<Script>) -> Json<Value> {
    let describe = |s: sql::Statement| {
        let mut found = json!({ "start": s.start, "end": s.end });
        if let Some(risk) = sql::risk(&s.text) {
            found["risk"] = json!(risk);
        }
        found
    };
    Json(sql::split(&body.script).into_iter().map(describe).collect())
}

/// The session that has a result of this tab open. Without one, the result is closed too.
fn session(app: &AppState, tab: &str) -> Result<Arc<Session>> {
    Ok(app.sessions.get(tab).ok_or_else(expired)?)
}

#[derive(Deserialize)]
pub struct Offset {
    offset: u64,
}

pub async fn rows(
    State(app): State<AppState>,
    Path((id, result)): Path<(String, u64)>,
    Query(query): Query<Offset>,
) -> Result<Response> {
    let (sender, receiver) = mpsc::channel(QUEUE);
    let session = app.sessions.get(&id);
    tokio::spawn(async move {
        match session {
            Some(session) => session.rows(result, query.offset, sender).await,
            None => {
                let _ = sender.send(Event::Failed { index: 0, error: expired(), ms: 0 }).await;
                // The end of every answer, without which it counts as broken off.
                let _ = sender.send(Event::Tx { state: Tx::Auto }).await;
            }
        }
    });
    Ok(stream(receiver, None))
}

pub async fn count(
    State(app): State<AppState>,
    Path((id, result)): Path<(String, u64)>,
) -> Result<Json<Value>> {
    let session = session(&app, &id)?;
    let count = to_the_end(async move { session.count(result).await }).await??;
    Ok(Json(json!({ "count": count })))
}

#[derive(Deserialize)]
pub struct CellAt {
    row: u64,
    column: usize,
}

pub async fn cell(
    State(app): State<AppState>,
    Path((id, result)): Path<(String, u64)>,
    Query(at): Query<CellAt>,
) -> Result<Json<Value>> {
    let session = session(&app, &id)?;
    let value = to_the_end(async move { session.cell(result, at.row, at.column).await }).await??;
    Ok(Json(json!({ "value": value })))
}

/// What the user chose for a file. A field that is not known is refused, because without it the file
/// could hold more than the user wants.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewExport {
    format: Format,
    /// The file name, without its extension.
    name: String,
    #[serde(default)]
    table: Option<Target>,
    #[serde(default)]
    harmless_formulas: bool,
    #[serde(default)]
    part: Option<Part>,
}

/// Checks an export and keeps its result open. The file comes with the key.
pub async fn prepare_export(
    State(app): State<AppState>,
    Path((id, result_id)): Path<(String, u64)>,
    Json(body): Json<NewExport>,
) -> Result<Json<Value>> {
    let session = session(&app, &id)?;
    let NewExport { format, name, table, harmless_formulas, part } = body;
    let choices = Choices { format, table, harmless_formulas };
    let order = Order { result_id, name, choices, part };
    let key = to_the_end(async move { session.prepare_export(order).await }).await??;
    Ok(Json(json!({ "key": key })))
}

/// Answers HEAD, which would otherwise run the export to learn its headers, and use up its key.
pub async fn only_get() -> (StatusCode, [(header::HeaderName, &'static str); 1]) {
    (StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, "GET")])
}

/// The file of a prepared export.
pub async fn export_file(
    State(app): State<AppState>,
    Path((id, key)): Path<(String, String)>,
) -> Result<Response> {
    let session = app.sessions.get(&id).ok_or_else(|| not_begun(NotBegun::Unknown))?;
    let download = session.begin_export(&key).map_err(not_begun)?;
    send_file(session, download).await
}

#[derive(Deserialize)]
pub struct CellsAt {
    cells: Vec<RowCells>,
}

/// Several values in full, for a copy.
pub async fn cells(
    State(app): State<AppState>,
    Path((id, result)): Path<(String, u64)>,
    Json(at): Json<CellsAt>,
) -> Result<Json<Value>> {
    let session = session(&app, &id)?;
    let values = to_the_end(async move { session.cells(result, &at.cells).await }).await??;
    Ok(Json(json!({ "values": values })))
}

fn not_begun(why: NotBegun) -> ApiError {
    match why {
        NotBegun::Unknown => ApiError::not_found("The export"),
        NotBegun::Taken => {
            let message = "This file was downloaded already, or its download still goes on. \
                           Export the result again.";
            ApiError::new(StatusCode::CONFLICT, "export_taken", message)
        }
        NotBegun::Ended(message) => export_failed(message),
    }
}

fn export_failed(message: String) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "export_failed", message)
}

/// Sends the file while it is written. The reply breaks off when the export does not end well, so
/// that the browser does not take the file for whole.
async fn send_file(session: Arc<Session>, download: Download) -> Result<Response> {
    let headers = attachment(download.order.choices.format, &download.order.name);
    let end = download.ending.subscribe();
    let (sender, mut receiver) = mpsc::channel(4);
    tokio::spawn(async move { session.export(download, sender).await });
    // A failure before the first part can still be reported as one.
    let Some(first) = receiver.recv().await else {
        let error = ended(end).await.error;
        return Err(export_failed(error.unwrap_or_else(|| "The export stopped.".into())));
    };
    let start = Some((Some(first), receiver, end));
    let parts = futures_util::stream::unfold(start, |state| async move {
        let (first, mut receiver, end) = state?;
        let part = match first {
            Some(part) => Some(part),
            None => receiver.recv().await,
        };
        match part {
            Some(part) => Some((Ok(part), Some((None, receiver, end)))),
            None => Some((Err(std::io::Error::other(ended(end).await.error?)), None)),
        }
    });
    Ok((headers, Body::from_stream(parts)).into_response())
}

/// Says how an export ended, or `null` while it goes on.
///
/// It does not wait. Browsers open only six connections to a server that speaks HTTP/1.1, and each
/// download has one already.
pub async fn export_end(
    State(app): State<AppState>,
    Path((id, key)): Path<(String, String)>,
) -> Result<Json<Option<Exported>>> {
    let session = app.sessions.get(&id).ok_or_else(|| not_begun(NotBegun::Unknown))?;
    Ok(Json(session.export_end(&key).map_err(not_begun)?))
}

/// Direct results are held only by the browser, which sends them back to be written.
pub const EXPORT_BODY_LIMIT: usize = 64 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportRows {
    format: Format,
    name: String,
    #[serde(default)]
    table: Option<Target>,
    #[serde(default)]
    harmless_formulas: bool,
    /// Whether it is for the clipboard: an `INSERT` has no transaction around it, and the text
    /// comes as JSON. When that breaks off, the browser notices, whatever is in between.
    #[serde(default)]
    clipboard: bool,
    /// These two are as they came with the result.
    columns: Vec<ColumnInfo>,
    #[serde(default)]
    styles: Styles,
    rows: Vec<Vec<Given>>,
}

/// A cell of the browser.
#[derive(Deserialize)]
#[serde(untagged)]
enum Given {
    /// Of a new row, in which the user has left it open.
    Missing {
        default: bool,
    },
    Cell(Cell),
}

pub async fn export_rows(Json(body): Json<ExportRows>) -> Result<Response> {
    let ExportRows { format, name, table, harmless_formulas, clipboard, columns, styles, rows } =
        body;
    let choices = Choices { format, table, harmless_formulas };
    let mut encoder = Encoder::new(&choices, &columns, &styles)
        .map_err(|message| PgFail::new(FailKind::Rejected, message))?;
    if clipboard {
        encoder = encoder.bare();
    }
    let mut file = encoder.head();
    for row in &rows {
        if row.len() != columns.len() {
            return Err(ApiError::invalid("A row does not have one value for each column."));
        }
        let text = |given: &'_ Given| match given {
            Given::Missing { .. } | Given::Cell(Cell::Null) => None,
            Given::Cell(Cell::Text(text) | Cell::Shortened { short: text, .. }) => {
                Some(text.clone())
            }
        };
        let values: Vec<Option<String>> = row.iter().map(text).collect();
        let values: Vec<Option<&str>> = values.iter().map(Option::as_deref).collect();
        if format.is_script() && values.iter().flatten().any(|text| text.contains('\0')) {
            // Programs that read a script take it for the end of the line.
            return Err(ApiError::invalid("A value holds a zero character."));
        }
        let lacks = |column: usize| matches!(row[column], Given::Missing { default: true });
        file.extend(encoder.row_with(&values, lacks));
    }
    file.extend(encoder.tail());
    if clipboard {
        let text = String::from_utf8(file).map_err(|e| ApiError::internal(e.to_string()))?;
        return Ok(Json(json!({ "text": text })).into_response());
    }
    Ok((attachment(format, &name), file).into_response())
}

/// Headers that make the browser save the reply as a file.
fn attachment(format: Format, name: &str) -> [(header::HeaderName, String); 2] {
    let unsafe_in_names = |c: char| c.is_control() || "\"\\/:*?<>|%".contains(c);
    let name = name.replace(unsafe_in_names, "_");
    let extension = format.extension();
    let plain = name.replace(|c: char| !c.is_ascii(), "_");
    let encoded: String = name
        .bytes()
        .map(|b| match b {
            b if b.is_ascii_alphanumeric() || b"-._".contains(&b) => (b as char).to_string(),
            b => format!("%{b:02X}"),
        })
        .collect();
    let value = format!(
        "attachment; filename=\"{plain}.{extension}\"; filename*=UTF-8''{encoded}.{extension}"
    );
    [(header::CONTENT_TYPE, format.content_type().into()), (header::CONTENT_DISPOSITION, value)]
}

pub async fn cancel(State(app): State<AppState>, Path(id): Path<String>) -> Result<StatusCode> {
    if let Some(session) = app.sessions.get(&id) {
        session.cancel().await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

pub async fn disconnect(State(app): State<AppState>, Path(id): Path<String>) -> StatusCode {
    app.sessions.close(&id).await;
    StatusCode::NO_CONTENT
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Ping {
    tab_ids: Vec<String>,
}

pub async fn ping(State(app): State<AppState>, Json(body): Json<Ping>) -> StatusCode {
    app.sessions.ping(&body.tab_ids);
    StatusCode::NO_CONTENT
}

fn check_setting(name: &str) -> Result<()> {
    match name {
        "theme" | "layout" | "preferences" => Ok(()),
        // Followed by the connection and the schema.
        _ if name.strip_prefix("diagram.").is_some_and(|rest| rest.contains('.')) => Ok(()),
        _ => Err(ApiError::not_found("The setting")),
    }
}

pub async fn setting(State(app): State<AppState>, Path(name): Path<String>) -> Result<Json<Value>> {
    check_setting(&name)?;
    let value = app.with_store(move |store| Ok(store.setting(&name)?)).await?;
    Ok(Json(json!({ "value": value })))
}

#[derive(Deserialize)]
pub struct Setting {
    value: String,
}

pub async fn set_setting(
    State(app): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<Setting>,
) -> Result<StatusCode> {
    check_setting(&name)?;
    app.with_store(move |store| Ok(store.set_setting(&name, &body.value)?)).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Sends events as lines of JSON while they happen. Dropping the response stops the work.
fn stream(receiver: mpsc::Receiver<Event>, history: Option<Recorder>) -> Response {
    let state = (receiver, history);
    let lines = futures_util::stream::unfold(state, |(mut receiver, mut history)| async move {
        let mut events = Vec::with_capacity(QUEUE);
        if receiver.recv_many(&mut events, QUEUE).await == 0 {
            // Once the browser sees the end, it can read the whole run in the history.
            if let Some(last) = history.as_mut().and_then(|history| history.last.take()) {
                let _ = last.await;
            }
            return None;
        }
        let mut bytes = Vec::new();
        for event in &events {
            if let Some(history) = &mut history {
                history.observe(event);
            }
            bytes.extend(event.to_line());
        }
        Some((Ok::<_, Infallible>(bytes), (receiver, history)))
    });
    ([(header::CONTENT_TYPE, "application/x-ndjson")], Body::from_stream(lines)).into_response()
}

/// Adds each statement of a run to the history when it ends.
struct Recorder {
    store: Arc<Store>,
    connection_id: String,
    running: Option<String>,
    /// The entry being written, which must come before the next one.
    last: Option<JoinHandle<()>>,
}

impl Recorder {
    fn observe(&mut self, event: &Event) {
        match event {
            Event::Statement { sql, .. } => self.running = Some(sql.clone()),
            Event::Done { ms, rows, end, .. } => {
                let partial = matches!(end, End::More | End::FirstPage);
                self.record(HistoryStatus::Ok, |entry| {
                    entry.ms = Some(*ms as i64);
                    entry.rows = Some(*rows as i64);
                    entry.rows_partial = partial;
                });
            }
            Event::Failed { error, ms, .. } => {
                let status = match error.kind {
                    FailKind::Cancelled => HistoryStatus::Cancelled,
                    _ => HistoryStatus::Failed,
                };
                self.record(status, |entry| {
                    entry.ms = Some(*ms as i64);
                    entry.error = Some(error.message.clone().into());
                });
            }
            _ => {}
        }
    }

    fn record(&mut self, status: HistoryStatus, complete: impl FnOnce(&mut NewHistory)) {
        let Some(sql) = self.running.take() else { return };
        let mut entry = NewHistory {
            connection_id: self.connection_id.clone(),
            sql: sql.into(),
            ms: None,
            rows: None,
            rows_partial: false,
            status,
            error: None,
        };
        complete(&mut entry);
        let store = self.store.clone();
        let last = self.last.take();
        self.last = Some(tokio::spawn(async move {
            if let Some(last) = last {
                let _ = last.await;
            }
            let write = move || {
                if let Err(e) = store.add_history(&entry) {
                    eprintln!("Cannot save history: {e}");
                }
            };
            let _ = tokio::task::spawn_blocking(write).await;
        }));
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.record(HistoryStatus::Cancelled, |entry| {
            entry.error = Some("Stopped before it finished.".into());
        });
    }
}
