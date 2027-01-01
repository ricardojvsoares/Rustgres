//! The SSH server in the form of a connection.

use crate::{
    error::ApiError,
    pg::{
        event::PgFail,
        tunnel::{self, Login, SshServer, TunnelFail, host_key},
    },
    secret::Secret,
    store::{SavedConnection, SavedSsh, Secrets, SshLogin, SshSecrets},
};
use axum::http::StatusCode;
use serde::{Deserialize, Deserializer};
use serde_json::json;
use std::iter;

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
    /// The whole key of the server. `None` means the saved one, if the way to it is the same.
    #[serde(default)]
    approved_key: Option<String>,
    /// The jump host before it.
    #[serde(default)]
    through: Option<Box<SshForm>>,
}

/// More are not needed, and each one takes its time.
const JUMPS: usize = 2;

/// Tells a field that is `null` from one that is missing, which `default` then makes `None`.
pub fn present<'de, D: Deserializer<'de>>(
    from: D,
) -> std::result::Result<Option<Option<SshForm>>, D::Error> {
    Option::deserialize(from).map(Some)
}

impl SshForm {
    pub fn check(&mut self) -> Result<()> {
        let servers = iter::successors(Some(&*self), |server| server.through.as_deref()).count();
        if servers > JUMPS + 1 {
            return Err(ApiError::invalid("There can be two jump hosts at most."));
        }
        self.check_way(true)?;
        Ok(())
    }

    /// Returns how many servers there are up to this one.
    fn check_way(&mut self, is_last: bool) -> Result<usize> {
        let number = match &mut self.through {
            Some(before) => before.check_way(false)? + 1,
            None => 1,
        };
        let name = named((!is_last).then_some(number));
        for (label, value) in [("host", &mut self.host), ("user", &mut self.user)] {
            *value = value.trim().to_owned();
            if value.is_empty() {
                return Err(ApiError::invalid(format!("Enter the {label} of {name}.")));
            }
        }
        if self.port == 0 {
            return Err(ApiError::invalid(format!("Enter a port of {name} from 1 to 65535.")));
        }
        Ok(number)
    }

    /// The new settings, and by position only those secrets that the chosen ways to log in need.
    pub fn apply(&self, saved: Option<&SavedSsh>) -> Result<(SavedSsh, Vec<SshSecrets>)> {
        let (through, before) = match &self.through {
            Some(server) => {
                let (server, secrets) = server.apply(saved)?;
                (Some(Box::new(server)), secrets)
            }
            None => (None, Vec::new()),
        };
        let mut ssh = SavedSsh {
            host: self.host.clone(),
            port: self.port,
            user: self.user.clone(),
            login: self.login,
            approved: None,
            has_password: false,
            has_private_key: false,
            has_passphrase: false,
            through,
        };
        ssh.approved = match &self.approved_key {
            Some(key) => Some(host_key::read(key).map_err(ApiError::invalid)?),
            None => {
                let mut servers = saved.into_iter().flat_map(SavedSsh::back);
                servers.find(|saved| saved.is_same_place(&ssh)).and_then(|it| it.approved.clone())
            }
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
        Ok((ssh, iter::once(secrets).chain(before).collect()))
    }
}

/// One of the servers on the way to a database.
pub struct Hop<'a> {
    pub position: usize,
    /// Its number, if it is a jump host. The first one is called first.
    pub jump: Option<usize>,
    pub server: &'a SavedSsh,
}

impl Hop<'_> {
    pub fn name(&self) -> String {
        named(self.jump)
    }
}

fn named(jump: Option<usize>) -> String {
    jump.map_or("the SSH server".into(), |number| format!("jump host {number}"))
}

/// The servers of a connection, in the order in which they are called.
pub fn way(connection: &SavedConnection) -> Vec<Hop<'_>> {
    let servers = connection.ssh.iter().flat_map(SavedSsh::back).enumerate();
    let mut way: Vec<_> = servers
        .map(|(position, server)| {
            let jump = (position > 0).then(|| server.back().count());
            Hop { position, jump, server }
        })
        .collect();
    way.reverse();
    way
}

fn is_given(secret: &Option<Secret>) -> bool {
    secret.as_ref().is_some_and(|secret| !secret.expose().is_empty())
}

/// Checks that there is something to log in with to each server. Whether a saved secret may be used is
/// checked before.
pub fn check_complete(
    new: &SavedConnection,
    given: &Secrets,
    saved: Option<&SavedConnection>,
) -> Result<()> {
    for hop in way(new) {
        let mut servers = saved.and_then(|it| it.ssh.as_ref()).into_iter().flat_map(SavedSsh::back);
        let saved = servers.find(|saved| hop.server.is_same_login(saved));
        let given = given.ssh(hop.position);
        let (given, is_saved, what) = match hop.server.login {
            SshLogin::Password => {
                (given.password, saved.is_some_and(|saved| saved.has_password), "password")
            }
            SshLogin::Key => {
                (given.private_key, saved.is_some_and(|saved| saved.has_private_key), "private key")
            }
        };
        if !(is_given(&given) || given.is_none() && is_saved) {
            return Err(ApiError::invalid(match (hop.server.login, hop.jump) {
                (SshLogin::Key, None) => "Enter the private key.".into(),
                _ => format!("Enter the {what} of {}.", hop.name()),
            }));
        }
    }
    Ok(())
}

/// Checks that somebody has confirmed who each server is.
pub fn check_approved(settings: &SavedConnection) -> Result<()> {
    let way = way(settings);
    let Some(hop) = way.iter().find(|hop| hop.server.approved.is_none()) else { return Ok(()) };
    let name = hop.name();
    let message = format!("Test the connection first, and confirm the key of {name}.");
    Err(ApiError::new(StatusCode::BAD_REQUEST, "test_first", message))
}

/// Opens the private keys, by position, only to see that this works.
pub async fn check_keys(settings: &SavedConnection, secrets: &[SshSecrets]) -> Result<()> {
    for hop in way(settings) {
        let Some(secrets) = secrets.get(hop.position) else { continue };
        let Some(key) = &secrets.private_key else { continue };
        let passphrase = secrets.passphrase.clone().filter(|_| is_given(&secrets.passphrase));
        let read = tunnel::read_key(key.clone(), passphrase).await;
        read.map_err(|fail| ApiError::invalid(tunnel::about(hop.jump, fail.message)))?;
    }
    Ok(())
}

/// Turns an unknown key into the question whether it is the right one. Whoever says yes sends the
/// same request again, with this key as the approved one.
pub fn ask(server: &SshServer, fail: TunnelFail) -> ApiError {
    let TunnelFail::UnknownKey { key, message, jump } = fail else {
        return PgFail::from(fail).into();
    };
    let way = server.way();
    let server = way.iter().find(|(number, _)| *number == jump).map_or(server, |(_, it)| it);
    let shown = host_key::show(&key);
    let question = json!({
        "host": server.host,
        "port": server.port,
        "kind": shown.kind,
        "fingerprint": shown.fingerprint,
        "key": host_key::write(&key),
        "previous": server.approved.as_ref().map(host_key::show),
        "jump": jump,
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
