use super::connections::{follow, resolve};
use crate::{
    AppState,
    error::ApiError,
    pg::{
        catalog::{self, Class, Completion, Details, Object, Schema, SchemaDetails},
        connect::ConnConfig,
        diagram::{self, Diagram},
        template::{self, Action, SchemaAction},
    },
};
use axum::{
    Json,
    extract::{Path, Query, State},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio_postgres::Client;

const SEARCH_LIMIT: u32 = 200;
/// More tables than this would be unreadable in one diagram.
const DIAGRAM_LIMIT: usize = 60;

type Result<T> = std::result::Result<T, ApiError>;

async fn client(app: &AppState, id: &str) -> Result<Arc<Client>> {
    let config = resolve(app, id).await?;
    client_with(app, id, &config).await
}

/// The connection for catalog requests, opened with settings that were just read.
pub(super) async fn client_with(
    app: &AppState,
    id: &str,
    config: &ConnConfig,
) -> Result<Arc<Client>> {
    let client = app.catalogs.client(id, config).await?;
    follow(app, id).await?;
    Ok(client)
}

#[derive(Deserialize)]
pub struct Shown {
    #[serde(default)]
    system: bool,
}

pub async fn schemas(
    State(app): State<AppState>,
    Path(id): Path<String>,
    Query(shown): Query<Shown>,
) -> Result<Json<Vec<Schema>>> {
    Ok(Json(catalog::schemas(&*client(&app, &id).await?, shown.system).await?))
}

#[derive(Deserialize)]
pub struct InSchema {
    schema: String,
}

pub async fn objects(
    State(app): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<InSchema>,
) -> Result<Json<Vec<Object>>> {
    Ok(Json(catalog::objects(&*client(&app, &id).await?, &query.schema).await?))
}

#[derive(Deserialize)]
pub struct Search {
    q: String,
    #[serde(default)]
    system: bool,
}

pub async fn search(
    State(app): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<Search>,
) -> Result<Json<Vec<Object>>> {
    let client = client(&app, &id).await?;
    Ok(Json(catalog::search(&client, &query.q, query.system, SEARCH_LIMIT).await?))
}

pub async fn completion(
    State(app): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<InSchema>,
) -> Result<Json<Completion>> {
    Ok(Json(catalog::completion(&*client(&app, &id).await?, &query.schema).await?))
}

#[derive(Deserialize)]
pub struct Which {
    kind: String,
    oid: u32,
}

impl Which {
    fn class(&self) -> Result<Class> {
        Class::of(&self.kind).ok_or_else(|| ApiError::invalid("Unknown kind."))
    }
}

pub async fn details(
    State(app): State<AppState>,
    Path(id): Path<String>,
    Query(which): Query<Which>,
) -> Result<Json<Details>> {
    let class = which.class()?;
    let found = catalog::details(&*client(&app, &id).await?, class, which.oid).await?;
    found.map(Json).ok_or_else(|| ApiError::not_found("The object"))
}

pub async fn object(
    State(app): State<AppState>,
    Path(id): Path<String>,
    Query(which): Query<Which>,
) -> Result<Json<Object>> {
    let class = which.class()?;
    let found = catalog::one_object(&*client(&app, &id).await?, class, which.oid).await?;
    found.map(Json).ok_or_else(|| ApiError::not_found("The object"))
}

#[derive(Deserialize)]
pub struct Named {
    name: String,
}

pub async fn schema(
    State(app): State<AppState>,
    Path(id): Path<String>,
    Query(named): Query<Named>,
) -> Result<Json<SchemaDetails>> {
    let found = catalog::schema(&*client(&app, &id).await?, &named.name).await?;
    found.map(Json).ok_or_else(|| ApiError::not_found("The schema"))
}

/// What to write a statement for: an object, or a schema by its name.
#[derive(Deserialize)]
#[serde(untagged)]
pub enum Subject {
    Object { oid: String, kind: String, action: Action },
    Schema { name: String, action: SchemaAction },
}

/// Writes a statement for the user to read, change or confirm. It runs nothing.
pub async fn statement(
    State(app): State<AppState>,
    Path(id): Path<String>,
    Query(subject): Query<Subject>,
) -> Result<Json<Value>> {
    let client = client(&app, &id).await?;
    let sql = match subject {
        Subject::Schema { name, action } => {
            template::schema_statement(&client, &name, action).await?
        }
        Subject::Object { oid, kind, action } => {
            // Untagged values arrive as text.
            let oid = oid.parse().map_err(|_| ApiError::invalid("The id is not a number."))?;
            let class = Which { kind, oid }.class()?;
            let written = template::statement(&client, class, oid, action).await?;
            let written = written.ok_or_else(|| ApiError::not_found("The object"))?;
            written
                .ok_or_else(|| ApiError::invalid("There is no such statement for this object."))?
        }
    };
    Ok(Json(json!({ "sql": sql })))
}

#[derive(Deserialize)]
pub struct Shape {
    schema: String,
    /// The ids of the tables to show, with commas between them. Empty means all, if they are few.
    #[serde(default)]
    tables: String,
}

pub async fn diagram(
    State(app): State<AppState>,
    Path(id): Path<String>,
    Query(shape): Query<Shape>,
) -> Result<Json<Diagram>> {
    let ids = shape.tables.split(',').filter(|id| !id.is_empty()).map(str::parse);
    let ids: Vec<u32> = ids.collect::<std::result::Result<_, _>>().map_err(|_| {
        ApiError::invalid("The tables must be given as numbers with commas between them.")
    })?;
    let client = client(&app, &id).await?;
    Ok(Json(diagram::diagram(&client, &shape.schema, &ids, DIAGRAM_LIMIT).await?))
}
