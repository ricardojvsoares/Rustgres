use super::tabs::to_the_end;
use crate::{
    AppState,
    error::ApiError,
    pg::connect::ConnConfig,
    secret::Secret,
    store::{SavedConnection, SslMode},
};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use serde::{Deserialize, Serialize, Serializer};
use serde_json::{Value, json};
use tokio::task::JoinSet;

/// The connection given in `DATABASE_URL`.
const ENV_ID: &str = "env";

type Result<T> = std::result::Result<T, ApiError>;

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Form {
    /// Set when testing changes to a saved connection.
    #[serde(default, skip_serializing)]
    id: Option<String>,
    name: String,
    host: String,
    port: u16,
    database: String,
    user: String,
    /// `None` means the saved password.
    #[serde(serialize_with = "reveal")]
    password: Option<Secret>,
    ssl_mode: SslMode,
    ca_cert: Option<String>,
    read_only: bool,
    color: Option<String>,
    #[serde(default)]
    default_schema: Option<String>,
}

/// Sends a password back to the user, who has just pasted it as part of an address.
fn reveal<S: Serializer>(password: &Option<Secret>, to: S) -> std::result::Result<S::Ok, S::Error> {
    password.as_ref().map(Secret::expose).serialize(to)
}

impl Form {
    fn check(mut self) -> Result<Form> {
        for field in [&mut self.name, &mut self.host, &mut self.database, &mut self.user] {
            *field = field.trim().to_owned();
        }
        for (label, value) in
            [("host", &self.host), ("database", &self.database), ("user", &self.user)]
        {
            if value.is_empty() {
                return Err(ApiError::invalid(format!("Enter the {label}.")));
            }
        }
        if self.port == 0 {
            return Err(ApiError::invalid("Enter a port from 1 to 65535."));
        }
        if self.name.is_empty() {
            self.name = format!("{} on {}", self.database, self.host);
        }
        self.ca_cert = self.ca_cert.filter(|pem| !pem.trim().is_empty());
        self.default_schema = self.default_schema.filter(|name| !name.trim().is_empty());
        Ok(self)
    }

    fn into_saved(self, id: String) -> SavedConnection {
        SavedConnection {
            id,
            name: self.name,
            host: self.host,
            port: self.port,
            database: self.database,
            user: self.user,
            ssl_mode: self.ssl_mode,
            ca_cert: self.ca_cert,
            read_only: self.read_only,
            color: self.color,
            default_schema: self.default_schema,
            has_password: false,
        }
    }
}

/// Finds what is needed to open a saved connection.
pub async fn resolve(app: &AppState, id: &str) -> Result<ConnConfig> {
    if id == ENV_ID
        && let Some(config) = env_connection(app)
    {
        return Ok(config);
    }
    let id = id.to_owned();
    app.with_store(move |store| {
        let saved = store.list_connections()?.into_iter().find(|c| c.id == id);
        let c = saved.ok_or_else(|| ApiError::not_found("The connection"))?;
        Ok(ConnConfig {
            password: store.connection_password(&id)?.map(Secret::from),
            host: c.host,
            port: c.port,
            database: c.database,
            user: c.user,
            ssl_mode: c.ssl_mode,
            ca_cert: c.ca_cert,
            read_only: c.read_only,
            default_schema: c.default_schema,
        })
    })
    .await
}

/// A saved password must not reach another server just because someone is logged in.
fn check_same_server(saved: &ConnConfig, form: &Form) -> Result<()> {
    if saved.password.is_none() || (&saved.host, saved.port) == (&form.host, form.port) {
        return Ok(());
    }
    let message = "Enter the password again. The saved one is only for the previous host and port.";
    Err(ApiError::invalid(message))
}

/// `main` has already checked that the address is valid.
fn env_connection(app: &AppState) -> Option<ConnConfig> {
    ConnConfig::from_url(app.config.database_url.as_ref()?.expose()).ok()
}

fn refuse_env(id: &str) -> Result<()> {
    if id != ENV_ID {
        return Ok(());
    }
    let message = "This connection comes from DATABASE_URL and cannot be changed here.";
    Err(ApiError::new(StatusCode::FORBIDDEN, "fixed_connection", message))
}

pub async fn list(State(app): State<AppState>) -> Result<Json<Vec<SavedConnection>>> {
    let mut connections = app.with_store(|store| Ok(store.list_connections()?)).await?;
    if let Some(c) = env_connection(&app) {
        let env = SavedConnection {
            id: ENV_ID.into(),
            name: "default".into(),
            host: c.host,
            port: c.port,
            database: c.database,
            user: c.user,
            ssl_mode: c.ssl_mode,
            ca_cert: None,
            read_only: false,
            color: None,
            default_schema: None,
            has_password: c.password.is_some(),
        };
        connections.insert(0, env);
    }
    Ok(Json(connections))
}

async fn save(app: &AppState, id: String, form: Form) -> Result<Json<SavedConnection>> {
    app.with_store(move |store| {
        let password = form.password.clone();
        let password = password.as_ref().map(|password| password.expose().as_str());
        store.save_connection(&form.into_saved(id.clone()), password)?;
        let saved = store.list_connections()?.into_iter().find(|c| c.id == id);
        saved.map(Json).ok_or_else(|| ApiError::not_found("The connection"))
    })
    .await
}

pub async fn create(
    State(app): State<AppState>,
    Json(form): Json<Form>,
) -> Result<Json<SavedConnection>> {
    let mut bytes = [0; 8];
    getrandom::fill(&mut bytes).map_err(|e| ApiError::internal(e.to_string()))?;
    let id = format!("c{:016x}", u64::from_be_bytes(bytes));
    save(&app, id, form.check()?).await
}

pub async fn update(
    State(app): State<AppState>,
    Path(id): Path<String>,
    Json(form): Json<Form>,
) -> Result<Json<SavedConnection>> {
    refuse_env(&id)?;
    let form = form.check()?;
    if form.password.is_none() {
        check_same_server(&resolve(&app, &id).await?, &form)?;
    } else {
        // Not `resolve`, which fails when the key is lost and the password must be entered again.
        resolve_exists(&app, &id).await?;
    }
    save(&app, id, form).await
}

async fn resolve_exists(app: &AppState, id: &str) -> Result<()> {
    let id = id.to_owned();
    app.with_store(move |store| match store.list_connections()?.iter().any(|c| c.id == id) {
        true => Ok(()),
        false => Err(ApiError::not_found("The connection")),
    })
    .await
}

pub async fn delete(State(app): State<AppState>, Path(id): Path<String>) -> Result<StatusCode> {
    refuse_env(&id)?;
    to_the_end(async move {
        app.catalogs.close(&id);
        let connection = id.clone();
        let tabs = app
            .with_store(move |store| {
                let tabs = store.list_tabs()?.into_iter().filter(|tab| tab.connection_id == id);
                let tabs: Vec<String> = tabs.map(|tab| tab.id).collect();
                store.delete_connection(&id)?;
                Ok(tabs)
            })
            .await?;
        // Together, because each may wait for a server that does not answer.
        let mut closing = JoinSet::new();
        for tab in tabs {
            let sessions = app.sessions.clone();
            closing.spawn(async move { sessions.close(&tab).await });
        }
        closing.spawn(async move { app.imports.close(&connection).await });
        closing.join_all().await;
        Ok(StatusCode::NO_CONTENT)
    })
    .await?
}

pub async fn test(State(app): State<AppState>, Json(form): Json<Form>) -> Result<Json<Value>> {
    let form = form.check()?;
    let password = match (&form.password, &form.id) {
        (None, Some(id)) => {
            let saved = resolve(&app, id).await?;
            check_same_server(&saved, &form)?;
            saved.password
        }
        (password, _) => password.clone(),
    };
    let config = ConnConfig {
        host: form.host,
        port: form.port,
        database: form.database,
        user: form.user,
        password: password.filter(|p| !p.expose().is_empty()),
        ssl_mode: form.ssl_mode,
        ca_cert: form.ca_cert,
        read_only: form.read_only,
        default_schema: form.default_schema,
    };
    let connected = config.connect().await?;
    let row = connected.client.query_one("SHOW server_version", &[]).await;
    let version: String =
        row.map_err(|e| ApiError::from(crate::pg::event::PgFail::from(e)))?.get(0);
    Ok(Json(json!({ "version": version })))
}

#[derive(Deserialize)]
pub struct Url {
    /// It may contain a password.
    url: Secret,
}

pub async fn parse_url(Json(body): Json<Url>) -> Result<Json<Form>> {
    let c = ConnConfig::from_url(body.url.expose()).map_err(ApiError::invalid)?;
    Ok(Json(Form {
        id: None,
        name: String::new(),
        host: c.host,
        port: c.port,
        database: c.database,
        user: c.user,
        password: c.password,
        ssl_mode: c.ssl_mode,
        ca_cert: None,
        read_only: false,
        color: None,
        default_schema: None,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_form_does_not_print_its_password() {
        let form = json!({ "name": "shop", "host": "db", "port": 5432, "database": "shop",
            "user": "ana", "password": "hidden", "sslMode": "disable", "caCert": null,
            "readOnly": false, "color": null });
        let form: Form = serde_json::from_value(form).unwrap();
        let printed = format!("{form:?} {form:#?}");
        assert!(printed.contains("shop"), "{printed}");
        assert!(!printed.contains("hidden"), "{printed}");
    }
}
