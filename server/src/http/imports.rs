use super::{catalog::client_with, connections::resolve, tabs::to_the_end};
use crate::{
    AppState,
    error::ApiError,
    import::{
        Broken, Format, Reader, Value,
        csv::guess_delimiter,
        detect::{Detector, Kind},
    },
    pg::{
        event::{Cell, LONG_VALUES},
        import::{self, Import, ImportFail, Into, Request, TargetTable, Warning},
        imports::Entry,
    },
};
use axum::{
    Json,
    body::Bytes,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::Arc;

/// The largest part of a file.
pub const PART_LIMIT: usize = 8 * 1024 * 1024;
const PREVIEW_ROWS: usize = 100;
/// How much a preview reads before it looks whether it has enough rows.
const PREVIEW_SLICE: usize = 4096;

const ENDED: &str = "This import has ended and cannot go on.";
const CHANGED: &str = "The connection's settings were changed, so the import was undone.";
const DELETED: &str = "The connection was deleted, so the import was undone.";

type Result<T> = std::result::Result<T, ApiError>;

#[derive(Deserialize)]
pub struct Start {
    format: Format,
    /// The first part of the file.
    text: String,
    /// Whether nothing comes after it.
    last: bool,
    /// Where the rows would go, when that was chosen already.
    into: Option<Into>,
}

#[derive(Default, Serialize)]
pub struct Preview {
    columns: Vec<Column>,
    rows: Vec<Row>,
    broken: Option<Broken>,
    /// The likeliest one of a CSV file, whatever was chosen.
    delimiter: Option<char>,
    /// The values that an import would refuse or change.
    warnings: Vec<Warning>,
    /// Why there are no warnings or not all of them, or why the import would not begin.
    reason: Option<String>,
}

#[derive(Serialize)]
struct Column {
    name: String,
    kind: Kind,
}

#[derive(Serialize)]
struct Row {
    row: u64,
    line: u64,
    /// Long ones may be shortened, as in a result.
    values: Option<Vec<Cell>>,
    error: Option<String>,
}

pub async fn preview(
    State(app): State<AppState>,
    Path(id): Path<String>,
    Json(start): Json<Start>,
) -> Result<Json<Preview>> {
    let config = resolve(&app, &id).await?;
    let (mut preview, read) = read_start(&start).map_err(ApiError::invalid)?;
    if let Some(into) = start.into {
        // What comes after the rows that are shown would only take time.
        let text = (&start.text.as_bytes()[..read], start.last);
        let rows = PREVIEW_ROWS as u64;
        match import::warnings(&config, into, start.format, text, rows).await {
            Ok((warnings, reason)) => {
                preview.warnings = warnings;
                preview.reason = reason;
            }
            Err(fail) => preview.reason = Some(explain(fail).0.message),
        }
    }
    Ok(Json(preview))
}

#[derive(Deserialize)]
pub struct Named {
    schema: String,
    table: String,
}

/// Describes a table that rows may go to.
pub async fn target(
    State(app): State<AppState>,
    Path(id): Path<String>,
    Query(Named { schema, table }): Query<Named>,
) -> Result<Json<TargetTable>> {
    let config = resolve(&app, &id).await?;
    let client = client_with(&app, &id, &config).await?;
    let target = import::target(&client, &schema, &table, config.read_only).await;
    Ok(Json(target.map_err(|fail| explain(fail).0)?))
}

/// Reads the first rows, and returns how many bytes that took. Names and mistakes that come after
/// them are left out.
fn read_start(start: &Start) -> std::result::Result<(Preview, usize), String> {
    let mut reader = Reader::new(&start.format)?;
    let mut preview = Preview::default();
    let quote = match &start.format {
        Format::Csv(csv) => Some(csv.quote),
        Format::Json | Format::Jsonl => None,
    };
    preview.delimiter = quote.map(|quote| guess_delimiter(start.text.as_bytes(), quote));
    let mut detectors: Vec<Detector> = Vec::new();
    let mut names = Vec::new();
    let mut allowance = LONG_VALUES;
    let mut add = |known: &[String], row: crate::import::Row| {
        if preview.rows.len() == PREVIEW_ROWS {
            return;
        }
        for name in known.iter().skip(names.len()) {
            names.push(name.clone());
            detectors.push(Detector::new(quote.is_none()));
        }
        let (values, error) = match row.values {
            Ok(values) => {
                detectors.iter_mut().zip(&values).for_each(|(detector, value)| detector.add(value));
                let cells = values.iter().map(|value| cell(value, &mut allowance)).collect();
                (Some(cells), None)
            }
            Err(message) => (None, Some(message)),
        };
        preview.rows.push(Row { row: row.number, line: row.line, values, error });
    };
    let mut result = Ok(());
    let mut count = 0;
    let mut read = 0;
    for slice in start.text.as_bytes().chunks(PREVIEW_SLICE) {
        result = reader.push(slice, |known, row| {
            count += 1;
            add(known, row);
        });
        read += slice.len();
        if result.is_err() || count >= PREVIEW_ROWS {
            break;
        }
    }
    if result.is_ok() && count < PREVIEW_ROWS && start.last {
        result = reader.finish(|known, row| {
            count += 1;
            add(known, row);
        });
    }
    if count < PREVIEW_ROWS {
        preview.broken = result.err();
        // A CSV file may have names but no rows.
        names = reader.columns().to_vec();
    }
    // Objects that came before a new name have no value for it.
    for values in preview.rows.iter_mut().filter_map(|row| row.values.as_mut()) {
        values.resize(names.len(), Cell::Null);
    }
    let kinds = detectors.iter().map(Detector::kind).chain(std::iter::repeat(Kind::Text));
    preview.columns =
        names.into_iter().zip(kinds).map(|(name, kind)| Column { name, kind }).collect();
    Ok((preview, read))
}

fn cell(value: &Value, allowance: &mut usize) -> Cell {
    let text = match value {
        Value::Null | Value::Missing => None,
        Value::Text(text) | Value::Number(text) | Value::Json(text) => Some(text.as_str()),
        Value::Bool(true) => Some("true"),
        Value::Bool(false) => Some("false"),
    };
    Cell::new(text, allowance)
}

pub async fn begin(
    State(app): State<AppState>,
    Path(id): Path<String>,
    Json(request): Json<Request>,
) -> Result<Response> {
    let config = resolve(&app, &id).await?;
    let import = match Import::begin(&config, request).await {
        Ok(import) => import,
        Err(fail) => return Ok(failure(fail)),
    };
    // The user agrees to this, so it is what the import itself goes by.
    let (sql, affects) = (json!(import.sql()), json!(import.affects()));
    let entry = Entry { connection: id, config, import };
    let id = app.imports.add(entry).map_err(|e| ApiError::internal(e.to_string()))?;
    // Whoever deletes the connection from now on finds this import. Before, nobody could.
    unchanged(&app, &id).await?;
    Ok(Json(json!({ "id": id, "sql": sql, "affects": affects })).into_response())
}

/// Takes one part of the file. The first has the number 0.
pub async fn part(
    State(app): State<AppState>,
    Path((id, number)): Path<(String, u64)>,
    part: Bytes,
) -> Result<Response> {
    let entry = unchanged(&app, &id).await?;
    Ok(answer(to_the_end(async move { entry.import.part(number, &part).await }).await?))
}

#[derive(Deserialize)]
pub struct Finish {
    /// How many parts the file has.
    parts: u64,
}

pub async fn finish(
    State(app): State<AppState>,
    Path(id): Path<String>,
    Json(Finish { parts }): Json<Finish>,
) -> Result<Response> {
    let entry = unchanged(&app, &id).await?;
    Ok(answer(to_the_end(async move { entry.import.finish(parts).await }).await?))
}

pub async fn cancel(State(app): State<AppState>, Path(id): Path<String>) -> Result<StatusCode> {
    let entry = find(&app, &id)?;
    if undo(&app, id, entry).await? {
        return Ok(StatusCode::NO_CONTENT);
    }
    let message = "This import can no longer be undone. Its rows were saved, or the connection was \
                   lost while Postgres was saving them.";
    Err(ApiError::new(StatusCode::CONFLICT, "already_imported", message))
}

/// False when it is too late.
async fn undo(app: &AppState, id: String, entry: Arc<Entry>) -> Result<bool> {
    let imports = app.imports.clone();
    to_the_end(async move { imports.cancel(&id, &entry).await }).await
}

fn find(app: &AppState, id: &str) -> Result<Arc<Entry>> {
    app.imports.get(id).ok_or_else(|| ended(ENDED))
}

/// Finds an import, and undoes it when the settings of its connection are not the same any more.
/// The connection may be read-only now, for example. An import that was saved stays so.
async fn unchanged(app: &AppState, id: &str) -> Result<Arc<Entry>> {
    let entry = find(app, id)?;
    let why = match resolve(app, &entry.connection).await {
        Ok(config) if config == entry.config => return Ok(entry),
        Ok(_) => CHANGED,
        Err(e) if e.status == StatusCode::NOT_FOUND => DELETED,
        Err(e) => return Err(e),
    };
    if !undo(app, id.to_owned(), entry.clone()).await? {
        return Ok(entry);
    }
    Err(ended(why))
}

fn ended(message: &str) -> ApiError {
    ApiError::new(StatusCode::GONE, "import_ended", message)
}

fn answer<T: Serialize>(result: std::result::Result<T, ImportFail>) -> Response {
    match result {
        Ok(value) => Json(value).into_response(),
        Err(fail) => failure(fail),
    }
}

fn failure(fail: ImportFail) -> Response {
    let (error, more) = explain(fail);
    let mut body = error.body();
    if let Some((name, value)) = more {
        body[name] = value;
    }
    (error.status, Json(body)).into_response()
}

/// The error for the browser, and a field with more about it.
fn explain(fail: ImportFail) -> (ApiError, Option<(&'static str, serde_json::Value)>) {
    let unprocessable = StatusCode::UNPROCESSABLE_ENTITY;
    match fail {
        ImportFail::Pg(fail) => (fail.into(), None),
        ImportFail::Refused(message) => (ApiError::invalid(message), None),
        ImportFail::Ended => (ended(ENDED), None),
        ImportFail::Outdated => (ended(CHANGED), None),
        ImportFail::Broken(broken) => {
            let message = format!("Line {}: {}", broken.line, broken.message);
            let error = ApiError::new(unprocessable, "broken_file", message);
            (error, Some(("broken", json!(broken))))
        }
        ImportFail::Invalid(problems) => {
            let rows = if problems.rows == 1 { "row is" } else { "rows are" };
            let message = format!("{} {rows} invalid, so nothing was imported.", problems.rows);
            let error = ApiError::new(unprocessable, "invalid_rows", message);
            (error, Some(("problems", json!(problems))))
        }
        ImportFail::Repeated(problems) => {
            let rows = if problems.rows == 1 { "row repeats" } else { "rows repeat" };
            let message = format!("{} {rows} a key, so nothing was imported.", problems.rows);
            let error = ApiError::new(unprocessable, "repeated_keys", message);
            (error, Some(("problems", json!(problems))))
        }
        ImportFail::OutOfOrder { expected } => {
            let message = format!("Part {expected} of the file must come next.");
            let error = ApiError::new(StatusCode::CONFLICT, "out_of_order", message);
            (error, Some(("expected", json!(expected))))
        }
    }
}
