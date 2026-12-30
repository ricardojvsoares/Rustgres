//! The SSH server in the form of a connection.

use crate::{
    error::ApiError,
    pg::{
        event::PgFail,
        tunnel::{self, Login, SshServer, TunnelFail, host_key},
    },
    secret::Secret,
    store::{SavedConnection, SavedSsh, SshLogin, SshSecrets},
};
use axum::http::StatusCode;
use serde::{Deserialize, Deserializer};
use serde_json::json;

type Result<T> = std::result::Result<T, ApiError>;

/// In a secret, `None` means the saved one, and an empty text that there is none.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SshForm {
    host: String,
    port: u16,
    user: String,
    login: SshLogin,
    #[serde(default)]
    password: Option<Secret>,
    #[serde(default)]
    private_key: Option<Secret>,
    #[serde(default)]
    passphrase: Option<Secret>,
    /// The whole key of the server. `None` means the saved one, if the address is the same.
    #[serde(default)]
    approved_key: Option<String>,
}

/// Tells a field that is `null` from one that is missing, which `default` then makes `None`.
pub fn present<'de, D: Deserializer<'de>>(
    from: D,
) -> std::result::Result<Option<Option<SshForm>>, D::Error> {
    Option::deserialize(from).map(Some)
}

impl SshForm {
    pub fn check(&mut self) -> Result<()> {
        for (label, value) in [("host", &mut self.host), ("user", &mut self.user)] {
            *value = value.trim().to_owned();
            if value.is_empty() {
                return Err(ApiError::invalid(format!("Enter the {label} of the SSH server.")));
            }
        }
        if self.port == 0 {
            return Err(ApiError::invalid("Enter a port of the SSH server from 1 to 65535."));
        }
        Ok(())
    }

    /// The new settings, and only those secrets that the chosen way to log in needs.
    pub fn apply(&self, saved: Option<&SavedSsh>) -> Result<(SavedSsh, SshSecrets)> {
        let approved = match &self.approved_key {
            Some(key) => Some(host_key::read(key).map_err(ApiError::invalid)?),
            None => saved
                .filter(|saved| (&saved.host, saved.port) == (&self.host, self.port))
                .and_then(|saved| saved.approved.clone()),
        };
        let ssh = SavedSsh {
            host: self.host.clone(),
            port: self.port,
            user: self.user.clone(),
            login: self.login,
            approved,
            has_password: false,
            has_private_key: false,
            has_passphrase: false,
            through: None,
        };
        let secrets = match self.login {
            SshLogin::Password => {
                SshSecrets { password: self.password.clone(), ..SshSecrets::default() }
            }
            SshLogin::Key => SshSecrets {
                password: None,
                private_key: self.private_key.clone(),
                passphrase: self.passphrase.clone(),
            },
        };
        Ok((ssh, secrets))
    }
}

fn is_given(secret: &Option<Secret>) -> bool {
    secret.as_ref().is_some_and(|secret| !secret.expose().is_empty())
}

/// Checks that there is something to log in with. Whether a saved secret may be used is checked
/// before.
pub fn check_complete(new: &SavedSsh, given: &SshSecrets, saved: Option<&SavedSsh>) -> Result<()> {
    let saved = saved.filter(|saved| new.is_same_login(saved));
    let (given, is_saved, message) = match new.login {
        SshLogin::Password => (
            &given.password,
            saved.is_some_and(|saved| saved.has_password),
            "Enter the password of the SSH server.",
        ),
        SshLogin::Key => (
            &given.private_key,
            saved.is_some_and(|saved| saved.has_private_key),
            "Enter the private key.",
        ),
    };
    let is_there = is_given(given) || given.is_none() && is_saved;
    if is_there { Ok(()) } else { Err(ApiError::invalid(message)) }
}

/// Opens the private keys, by position, only to see that this works.
pub async fn check_keys(settings: &SavedConnection, secrets: &[SshSecrets]) -> Result<()> {
    let servers = settings.ssh.iter().flat_map(SavedSsh::back).enumerate();
    for ((position, server), secrets) in servers.zip(secrets) {
        let Some(key) = &secrets.private_key else { continue };
        let passphrase = secrets.passphrase.clone().filter(|_| is_given(&secrets.passphrase));
        let read = tunnel::read_key(key.clone(), passphrase).await;
        read.map_err(|fail| {
            ApiError::invalid(tunnel::about(jump(position, server), fail.message))
        })?;
    }
    Ok(())
}

/// The number of a jump host, counted from the first one that is called.
fn jump(position: usize, server: &SavedSsh) -> Option<usize> {
    (position > 0).then(|| server.back().count())
}

/// Turns an unknown key into the question whether it is the right one. Whoever says yes sends the
/// same request again, with this key as the approved one.
pub fn ask(server: &SshServer, fail: TunnelFail) -> ApiError {
    let TunnelFail::UnknownKey { key, message, .. } = fail else {
        return PgFail::from(fail).into();
    };
    let shown = host_key::show(&key);
    let question = json!({
        "host": server.host,
        "port": server.port,
        "kind": shown.kind,
        "fingerprint": shown.fingerprint,
        "key": host_key::write(&key),
        "previous": server.approved.as_ref().map(host_key::show),
    });
    let code = match server.approved {
        Some(_) => "ssh_key_changed",
        None => "ssh_key_unknown",
    };
    let beside = Some(Box::new(("sshKey", question)));
    ApiError { beside, ..ApiError::new(StatusCode::CONFLICT, code, message) }
}

/// The way to a server whose secrets are all there, by position.
pub fn server(ssh: SavedSsh, secrets: Vec<SshSecrets>) -> SshServer {
    reached_with(ssh, &mut secrets.into_iter())
}

fn reached_with(ssh: SavedSsh, all: &mut impl Iterator<Item = SshSecrets>) -> SshServer {
    let secrets = all.next().unwrap_or_default();
    let or_empty = |secret: Option<Secret>| secret.unwrap_or_else(|| "".into());
    let login = match ssh.login {
        SshLogin::Password => Login::Password(or_empty(secrets.password)),
        SshLogin::Key => Login::Key {
            key: or_empty(secrets.private_key),
            passphrase: secrets.passphrase.filter(|passphrase| !passphrase.expose().is_empty()),
        },
    };
    SshServer {
        host: ssh.host,
        port: ssh.port,
        user: ssh.user,
        login,
        approved: ssh.approved,
        through: ssh.through.map(|before| Box::new(reached_with(*before, all))),
    }
}
