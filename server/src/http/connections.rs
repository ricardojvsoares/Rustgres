mod secrets;
mod ssh;

use super::tabs::to_the_end;
use crate::{
    AppState,
    error::ApiError,
    pg::{
        connect::{CONNECT_TIMEOUT, ConnConfig},
        registry::END_WITHIN,
        tunnel::{SharedTunnel, SshServer, Tunnels},
    },
    secret::Secret,
    store::{
        SavedConnection, SavedSsh, Secrets, SshLogin, SshSecrets, SslMode, Store, StoreError,
        Stored,
    },
};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use serde::{Deserialize, Serialize, Serializer};
use serde_json::{Value, json};
use ssh::SshForm;
use std::sync::Arc;
use tokio::time::timeout;

/// The connection given in `DATABASE_URL`.
const ENV_ID: &str = "env";

type Result<T> = std::result::Result<T, ApiError>;

#[derive(Debug, Clone, Deserialize, Serialize)]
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
    /// `Some(None)` means none. If the field is missing, a saved connection keeps its own, because
    /// a page from before an upgrade does not know it.
    #[serde(default, deserialize_with = "ssh::present", skip_serializing)]
    ssh: Option<Option<SshForm>>,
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
        if let Some(Some(ssh)) = &mut self.ssh {
            ssh.check()?;
        }
        Ok(self)
    }

    /// What this makes of the saved connection, or a new one: its settings, and the secrets that
    /// were given. Fails when secrets are missing, or saved ones may not be used.
    fn apply(
        &self,
        id: &str,
        saved: Option<&SavedConnection>,
    ) -> Result<(SavedConnection, Secrets)> {
        let saved_ssh = saved.and_then(|saved| saved.ssh.as_ref());
        let (ssh, secrets) = match &self.ssh {
            None => (saved_ssh.cloned(), Vec::new()),
            Some(None) => (None, Vec::new()),
            Some(Some(form)) => {
                let (ssh, secrets) = form.apply(saved_ssh)?;
                (Some(ssh), secrets)
            }
        };
        let secrets = Secrets { password: self.password.clone(), ssh: secrets };
        let settings = SavedConnection {
            id: id.to_owned(),
            name: self.name.clone(),
            host: self.host.clone(),
            port: self.port,
            database: self.database.clone(),
            user: self.user.clone(),
            ssl_mode: self.ssl_mode,
            ca_cert: self.ca_cert.clone(),
            read_only: self.read_only,
            color: self.color.clone(),
            default_schema: self.default_schema.clone(),
            has_password: false,
            ssh,
        };
        if let Some(saved) = saved {
            secrets::check(saved, &settings, &secrets)?;
        }
        ssh::check_complete(&settings, &secrets, saved)?;
        Ok((settings, secrets))
    }

    /// Like `apply`, for a connection that will be saved. Every part of the program may then log in
    /// to its SSH servers, so somebody must have confirmed who they are.
    fn apply_approved(
        &self,
        id: &str,
        saved: Option<&SavedConnection>,
    ) -> Result<(SavedConnection, Secrets)> {
        let (settings, secrets) = self.apply(id, saved)?;
        ssh::check_approved(&settings)?;
        Ok((settings, secrets))
    }
}

/// Finds what is needed to open a saved connection.
pub async fn resolve(app: &AppState, id: &str) -> Result<ConnConfig> {
    if id == ENV_ID
        && let Some(config) = env_connection(app)
    {
        return Ok(config);
    }
    let (id, tunnels) = (id.to_owned(), app.tunnels.clone());
    app.with_store(move |store| {
        store.with_connection(&id, |saved| current(&tunnels, saved))?.ok_or_else(unknown)?
    })
    .await
}

/// How to open a connection as it is saved now. Nobody may change it meanwhile.
fn current(tunnels: &Tunnels, saved: Stored) -> Result<ConnConfig> {
    let secrets = fill(Secrets::default(), &saved, &saved.settings)?;
    let id = saved.settings.id.clone();
    Ok(config(saved.settings, secrets, |server| tunnels.of(&id, server)))
}

/// Closes whatever was opened with earlier settings of a connection, as soon as nothing uses it.
/// Its name and colour do not matter for that.
///
/// To be called after a change, and after opening something, because the change did not see what was
/// still on its way. If the connection was deleted meanwhile, closes everything and fails.
pub async fn follow(app: &AppState, id: &str) -> Result<()> {
    if id == ENV_ID && app.config.database_url.is_some() {
        return Ok(());
    }
    let (all, saved) = (app.clone(), id.to_owned());
    if app.with_store(move |store| Ok(follow_in(&all, store, &saved)?)).await? {
        return Ok(());
    }
    app.catalogs.close(id);
    // Nobody waits, because the server may not answer.
    drop(app.sessions.close_all(id));
    Err(unknown())
}

/// Works while nobody can change the connection, so the last change counts. False when there is no
/// such connection.
fn follow_in(app: &AppState, store: &Store, id: &str) -> std::result::Result<bool, StoreError> {
    let found = store.with_connection(id, |saved| {
        // Without its secrets nobody can open it again, and what is open has others.
        let config = current(&app.tunnels, saved).ok();
        app.sessions.follow(id, config.as_ref());
        app.catalogs.follow(id, config.as_ref());
        app.imports.follow(id, config.as_ref());
    })?;
    Ok(found.is_some())
}

fn unknown() -> ApiError {
    ApiError::not_found("The connection")
}

/// Adds the saved secrets to those that were given. Only what is needed is decrypted, because the
/// encryption key may have been lost. Whether they may be used for `new` is checked before.
fn fill(given: Secrets, saved: &Stored, new: &SavedConnection) -> Result<Secrets> {
    let servers = new.ssh.iter().flat_map(SavedSsh::back).enumerate();
    let ssh = servers.map(|(position, server)| fill_ssh(given.ssh(position), saved, server));
    let ssh = ssh.collect::<Result<_>>()?;
    let password = match given.password {
        None => saved.password()?,
        given => given,
    };
    Ok(Secrets { password, ssh })
}

fn fill_ssh(given: SshSecrets, saved: &Stored, server: &SavedSsh) -> Result<SshSecrets> {
    Ok(match server.login {
        SshLogin::Password if given.password.is_none() => {
            SshSecrets { password: saved.ssh_password(server)?, ..given }
        }
        SshLogin::Password => given,
        // The saved passphrase belongs to the saved key.
        SshLogin::Key if given.private_key.is_some() => given,
        SshLogin::Key => {
            let passphrase = match given.passphrase {
                None => saved.passphrase(server)?,
                given => given,
            };
            SshSecrets { password: None, private_key: saved.private_key(server)?, passphrase }
        }
    })
}

/// How to reach the database of a connection. `tunnel` chooses the way to an SSH server.
fn config(
    c: SavedConnection,
    mut secrets: Secrets,
    tunnel: impl FnOnce(SshServer) -> Arc<SharedTunnel>,
) -> ConnConfig {
    let password = secrets.password.take().filter(|password| !password.expose().is_empty());
    ConnConfig {
        host: c.host,
        port: c.port,
        database: c.database,
        user: c.user,
        password,
        ssl_mode: c.ssl_mode,
        ca_cert: c.ca_cert,
        read_only: c.read_only,
        default_schema: c.default_schema,
        ssh: c.ssh.map(|ssh| tunnel(ssh::server(ssh, secrets.ssh))),
    }
}

/// A test does not use the tunnel of the saved connection. It is about whether one can log in.
fn own_tunnel(server: SshServer) -> Arc<SharedTunnel> {
    Arc::new(SharedTunnel::new(server))
}

/// `main` has already checked that the address is valid.
fn env_connection(app: &AppState) -> Option<ConnConfig> {
    ConnConfig::from_url(app.config.database_url.as_ref()?.expose()).ok()
}

fn env_settings(c: &ConnConfig) -> SavedConnection {
    SavedConnection {
        id: ENV_ID.into(),
        name: "default".into(),
        host: c.host.clone(),
        port: c.port,
        database: c.database.clone(),
        user: c.user.clone(),
        ssl_mode: c.ssl_mode,
        ca_cert: None,
        read_only: false,
        color: None,
        default_schema: None,
        has_password: c.password.is_some(),
        ssh: None,
    }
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
        connections.insert(0, env_settings(&c));
    }
    Ok(Json(connections))
}

pub async fn create(
    State(app): State<AppState>,
    Json(form): Json<Form>,
) -> Result<Json<SavedConnection>> {
    let mut bytes = [0; 8];
    getrandom::fill(&mut bytes).map_err(|e| ApiError::internal(e.to_string()))?;
    let id = format!("c{:016x}", u64::from_be_bytes(bytes));
    let (settings, secrets) = form.check()?.apply_approved(&id, None)?;
    ssh::check_keys(&settings, &secrets.ssh).await?;
    app.with_store(move |store| {
        store.save_connection(&settings, &secrets)?;
        Ok(Json(store.connection(&settings.id)?.ok_or_else(unknown)?.settings))
    })
    .await
}

pub async fn update(
    State(app): State<AppState>,
    Path(id): Path<String>,
    Json(form): Json<Form>,
) -> Result<Json<SavedConnection>> {
    refuse_env(&id)?;
    let form = form.check()?;
    let keys = checked_keys(&app, &id, &form).await?;
    let all = app.clone();
    app.with_store(move |store| {
        // Another change may have come since the key was read, so everything is checked again.
        let change = |saved: &SavedConnection| -> Result<_> {
            let (settings, secrets) = form.apply_approved(&saved.id, Some(saved))?;
            let both = secrets.ssh.into_iter().zip(keys);
            let ssh = both.map(|(given, private_key)| SshSecrets { private_key, ..given });
            Ok((settings, Secrets { password: secrets.password, ssh: ssh.collect() }))
        };
        let changed = store.change_connection(&id, change)?.ok_or_else(unknown)?;
        follow_in(&all, store, &id)?;
        Ok(Json(changed))
    })
    .await
}

/// Checks that new private keys and passphrases work, before anything is changed. Returns the keys to
/// save, by position. With a new passphrase that is always the one that it opens, even if it was
/// saved before.
async fn checked_keys(app: &AppState, id: &str, form: &Form) -> Result<Vec<Option<Secret>>> {
    let (id, form) = (id.to_owned(), form.clone());
    let (settings, secrets) = app
        .with_store(move |store| {
            let saved = store.connection(&id)?.ok_or_else(unknown)?;
            let (settings, given) = form.apply_approved(&id, Some(&saved.settings))?;
            let servers = settings.ssh.iter().flat_map(SavedSsh::back).enumerate();
            let ssh = servers.map(|(position, server)| match given.ssh(position) {
                SshSecrets { private_key: None, passphrase: None, .. } => Ok(SshSecrets::default()),
                given => fill_ssh(given, &saved, server),
            });
            let ssh = ssh.collect::<Result<Vec<_>>>()?;
            Ok((settings, ssh))
        })
        .await?;
    ssh::check_keys(&settings, &secrets).await?;
    Ok(secrets.into_iter().map(|secrets| secrets.private_key).collect())
}

pub async fn delete(State(app): State<AppState>, Path(id): Path<String>) -> Result<StatusCode> {
    refuse_env(&id)?;
    to_the_end(async move {
        let connection = id.clone();
        app.with_store(move |store| Ok(store.delete_connection(&id)?)).await?;
        // Only now, because until it is deleted a request could open it again. What is still on its
        // way closes in `follow`.
        let tunnels = app.tunnels.retire(&connection);
        app.catalogs.close(&connection);
        let sessions = app.sessions.close_all(&connection);
        let stopped = tokio::spawn(async move {
            tokio::join!(sessions, app.imports.close(&connection));
        });
        // All of this goes on by itself, because the server may not answer.
        let ended = tokio::spawn(async move {
            let _ = timeout(CONNECT_TIMEOUT, stopped).await;
            // Last, because stopping a statement needs them. It could write otherwise, after the
            // user has deleted the connection.
            tunnels.end();
        });
        let _ = timeout(END_WITHIN, ended).await;
        Ok(StatusCode::NO_CONTENT)
    })
    .await?
}

pub async fn test(State(app): State<AppState>, Json(form): Json<Form>) -> Result<Json<Value>> {
    let form = form.check()?;
    let config = match form.id.clone() {
        None => {
            let (settings, secrets) = form.apply("", None)?;
            config(settings, secrets, own_tunnel)
        }
        Some(id) => changed(&app, id, form).await?,
    };
    // Opened here, because only a test can ask the user about the server's key. The connection below
    // uses the same tunnel, which ends with it.
    let _tunnel = match &config.ssh {
        Some(ssh) => Some(ssh.get().await.map_err(|fail| ssh::ask(ssh.server(), fail))?),
        None => None,
    };
    let connected = config.connect().await?;
    let row = connected.client.query_one("SHOW server_version", &[]).await;
    let version: String =
        row.map_err(|e| ApiError::from(crate::pg::event::PgFail::from(e)))?.get(0);
    Ok(Json(json!({ "version": version })))
}

/// How a saved connection would be reached after this change.
async fn changed(app: &AppState, id: String, form: Form) -> Result<ConnConfig> {
    if id == ENV_ID
        && let Some(env) = env_connection(app)
    {
        let (settings, given) = form.apply(&id, Some(&env_settings(&env)))?;
        let secrets = Secrets { password: given.password.or(env.password), ..given };
        return Ok(config(settings, secrets, own_tunnel));
    }
    app.with_store(move |store| {
        let saved = store.connection(&id)?.ok_or_else(unknown)?;
        let (settings, given) = form.apply(&id, Some(&saved.settings))?;
        let secrets = fill(given, &saved, &settings)?;
        Ok(config(settings, secrets, own_tunnel))
    })
    .await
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
        ssh: None,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_form_does_not_print_its_secrets() {
        let form = json!({ "name": "shop", "host": "db", "port": 5432, "database": "shop",
            "user": "ana", "password": "hidden", "sslMode": "disable", "caCert": null,
            "readOnly": false, "color": null, "ssh": { "host": "bastion", "port": 22,
            "user": "ana", "login": "key", "password": "hidden", "privateKey": "hidden",
            "passphrase": "hidden" } });
        let form: Form = serde_json::from_value(form).unwrap();
        let printed = format!("{form:?} {form:#?}");
        assert!(printed.contains("shop") && printed.contains("bastion"));
        assert!(!printed.contains("hidden"));
    }
}
