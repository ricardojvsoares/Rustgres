//! Saved connections, the SSH servers on the way to them, and the secrets of both.

use super::{Cipher, Result, Store, StoreError};
use crate::{pg::tunnel::host_key, secret::Secret};
use rusqlite::{Connection, OptionalExtension, Row, params};
use russh::keys::PublicKey;
use serde::{Deserialize, Serialize, Serializer};
use serde_json::json;
use std::iter;

/// A stricter mode is greater.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SslMode {
    Disable,
    Prefer,
    Require,
    VerifyFull,
}

impl SslMode {
    pub fn as_str(self) -> &'static str {
        match self {
            SslMode::Disable => "disable",
            SslMode::Prefer => "prefer",
            SslMode::Require => "require",
            SslMode::VerifyFull => "verify-full",
        }
    }

    pub fn parse(text: &str) -> Option<SslMode> {
        [SslMode::Disable, SslMode::Prefer, SslMode::Require, SslMode::VerifyFull]
            .into_iter()
            .find(|mode| mode.as_str() == text)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedConnection {
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub database: String,
    pub user: String,
    pub ssl_mode: SslMode,
    pub ca_cert: Option<String>,
    pub read_only: bool,
    pub color: Option<String>,
    /// Searched first for names without a schema.
    pub default_schema: Option<String>,
    /// Reported by the store and ignored when saving.
    pub has_password: bool,
    pub ssh: Option<SavedSsh>,
}

/// The SSH server that a connection goes through.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedSsh {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub login: SshLogin,
    /// The key that the user has confirmed. `None` if the saved one cannot be read.
    #[serde(serialize_with = "shown")]
    pub approved: Option<PublicKey>,
    // Reported by the store and ignored when saving.
    pub has_password: bool,
    pub has_private_key: bool,
    pub has_passphrase: bool,
    /// The jump host before it.
    pub through: Option<Box<SavedSsh>>,
}

fn shown<S: Serializer>(key: &Option<PublicKey>, to: S) -> std::result::Result<S::Ok, S::Error> {
    key.as_ref().map(host_key::show).serialize(to)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SshLogin {
    Key,
    Password,
}

impl SshLogin {
    fn as_str(self) -> &'static str {
        match self {
            SshLogin::Key => "key",
            SshLogin::Password => "password",
        }
    }
}

impl SavedSsh {
    /// This server, which has position 0, then the jump host before it, and so on.
    pub fn back(&self) -> impl Iterator<Item = &SavedSsh> {
        iter::successors(Some(self), |server| server.through.as_deref())
    }

    /// Whether secrets that were entered for this server are for the other one too. The way to it
    /// counts as well, because the same address can be another machine behind another server.
    pub fn is_same_login(&self, other: &SavedSsh) -> bool {
        let logins = |server: &SavedSsh| -> Vec<_> {
            server.back().map(|ssh| (ssh.host.clone(), ssh.port, ssh.user.clone())).collect()
        };
        logins(self) == logins(other)
    }

    /// Whether the key that was confirmed for this server is for the other one too. Who logs in on
    /// the way does not matter for that.
    pub fn is_same_place(&self, other: &SavedSsh) -> bool {
        let places = |server: &SavedSsh| -> Vec<_> {
            server.back().map(|ssh| (ssh.host.clone(), ssh.port)).collect()
        };
        places(self) == places(other)
    }

    /// Two different ones never read the same, and none reads like the id of a connection. The way
    /// to the server is part of it, so that no secret can be moved to another place on the way.
    fn purpose(&self, connection: &str, secret: &str) -> String {
        let mut all = vec![json!("ssh"), json!(connection), json!(secret)];
        for server in self.back() {
            all.extend([json!(server.host), json!(server.port), json!(server.user)]);
        }
        json!(all).to_string()
    }
}

/// What to do with the secrets when saving: `None` keeps the saved one, and an empty one removes it.
#[derive(Debug, Clone, Default)]
pub struct Secrets {
    /// The database's.
    pub password: Option<Secret>,
    /// Those of the SSH servers, by position. What is missing keeps the saved ones.
    pub ssh: Vec<SshSecrets>,
}

#[derive(Debug, Clone, Default)]
pub struct SshSecrets {
    pub password: Option<Secret>,
    /// A new key also removes the saved passphrase.
    pub private_key: Option<Secret>,
    pub passphrase: Option<Secret>,
}

impl Secrets {
    pub fn ssh(&self, position: usize) -> SshSecrets {
        self.ssh.get(position).cloned().unwrap_or_default()
    }
}

/// A saved connection as it was at one moment. Each secret is decrypted only when it is asked for.
/// So with a wrong key the settings can still be read, and the secrets entered again.
pub struct Stored {
    pub settings: SavedConnection,
    encrypted: Encrypted,
    cipher: Cipher,
}

#[derive(Default)]
struct Encrypted {
    password: Option<Vec<u8>>,
    /// By position.
    ssh: Vec<EncryptedSsh>,
}

#[derive(Default, Clone)]
struct EncryptedSsh {
    password: Option<Vec<u8>>,
    private_key: Option<Vec<u8>>,
    passphrase: Option<Vec<u8>>,
}

const PASSWORD: &str = "password";
const PRIVATE_KEY: &str = "private_key";
const PASSPHRASE: &str = "passphrase";

impl Stored {
    /// Whether all secrets were encrypted with this key.
    fn is_readable(&self) -> bool {
        let reads = [Stored::ssh_password, Stored::private_key, Stored::passphrase];
        let mut servers = self.settings.ssh.iter().flat_map(SavedSsh::back);
        self.password().is_ok()
            && servers.all(|server| reads.iter().all(|read| read(self, server).is_ok()))
    }

    /// The database's.
    pub fn password(&self) -> Result<Option<Secret>> {
        self.decrypt(&self.settings.id, &self.encrypted.password)
    }

    /// The password that was entered for this SSH server, if there is one.
    pub fn ssh_password(&self, server: &SavedSsh) -> Result<Option<Secret>> {
        self.decrypt_ssh(server, PASSWORD, self.encrypted_for(server).password)
    }

    pub fn private_key(&self, server: &SavedSsh) -> Result<Option<Secret>> {
        self.decrypt_ssh(server, PRIVATE_KEY, self.encrypted_for(server).private_key)
    }

    pub fn passphrase(&self, server: &SavedSsh) -> Result<Option<Secret>> {
        self.decrypt_ssh(server, PASSPHRASE, self.encrypted_for(server).passphrase)
    }

    /// What was encrypted for another server cannot be read for this one.
    fn encrypted_for(&self, server: &SavedSsh) -> EncryptedSsh {
        let servers = self.settings.ssh.iter().flat_map(SavedSsh::back);
        let mut both = servers.zip(&self.encrypted.ssh);
        let found = both.find(|(saved, _)| saved.is_same_login(server));
        found.map(|(_, encrypted)| encrypted.clone()).unwrap_or_default()
    }

    fn decrypt_ssh(
        &self,
        server: &SavedSsh,
        name: &str,
        secret: Option<Vec<u8>>,
    ) -> Result<Option<Secret>> {
        self.decrypt(&server.purpose(&self.settings.id, name), &secret)
    }

    fn decrypt(&self, purpose: &str, secret: &Option<Vec<u8>>) -> Result<Option<Secret>> {
        let Some(secret) = secret else { return Ok(None) };
        Ok(Some(self.cipher.decrypt(purpose, secret)?.into()))
    }
}

const SELECT: &str =
    "SELECT id, name, host, port, database, user, ssl_mode, ca_cert, read_only, color,
            default_schema, password
     FROM connections";

const SELECT_SSH: &str =
    "SELECT host, port, user, login, approved_key, password, private_key, passphrase
     FROM ssh_servers WHERE connection_id = ?1 ORDER BY position";

impl Store {
    pub fn list_connections(&self) -> Result<Vec<SavedConnection>> {
        let db = self.db();
        let mut query = db.prepare_cached(&format!("{SELECT} ORDER BY name COLLATE NOCASE, id"))?;
        let rows = query.query_map([], |row| Ok(self.stored(&db, row)?.settings))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Whether a secret was encrypted with another key.
    pub(super) fn has_unreadable_secrets(&self) -> Result<bool> {
        let db = self.db();
        let mut query = db.prepare(SELECT)?;
        for stored in query.query_map([], |row| self.stored(&db, row))? {
            if !stored?.is_readable() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Reads the settings and the secrets together, because another change may follow at once.
    pub fn connection(&self, id: &str) -> Result<Option<Stored>> {
        self.with_connection(id, |stored| stored)
    }

    /// Like [`Store::connection`], but the connection cannot be changed or deleted before `read`
    /// has returned.
    pub fn with_connection<T>(
        &self,
        id: &str,
        read: impl FnOnce(Stored) -> T,
    ) -> Result<Option<T>> {
        let db = self.db();
        Ok(self.read_connection(&db, id)?.map(read))
    }

    /// Creates or replaces a connection.
    pub fn save_connection(&self, c: &SavedConnection, secrets: &Secrets) -> Result<()> {
        let mut db = self.db();
        let tx = db.transaction()?;
        self.write_connection(&tx, c, secrets)?;
        Ok(tx.commit()?)
    }

    /// Replaces a connection, if it still exists, with what `change` makes of the saved one. Nothing
    /// else can be written in between.
    pub fn change_connection<E: From<StoreError>>(
        &self,
        id: &str,
        change: impl FnOnce(&SavedConnection) -> std::result::Result<(SavedConnection, Secrets), E>,
    ) -> std::result::Result<Option<SavedConnection>, E> {
        let mut db = self.db();
        let tx = db.transaction().map_err(StoreError::from)?;
        let Some(saved) = self.read_connection(&tx, id)? else { return Ok(None) };
        let (settings, secrets) = change(&saved.settings)?;
        self.write_connection(&tx, &settings, &secrets)?;
        let changed = self.read_connection(&tx, id)?;
        tx.commit().map_err(StoreError::from)?;
        Ok(changed.map(|changed| changed.settings))
    }

    fn stored(&self, db: &Connection, row: &Row) -> rusqlite::Result<Stored> {
        let id: String = row.get(0)?;
        let mut query = db.prepare_cached(SELECT_SSH)?;
        let servers = query.query_map([&id], ssh_server)?.collect::<rusqlite::Result<Vec<_>>>()?;
        let (servers, ssh): (Vec<_>, Vec<_>) = servers.into_iter().unzip();
        // The last one is called first.
        let join = |before, server| SavedSsh { through: Some(Box::new(before)), ..server };
        let encrypted = Encrypted { password: row.get(11)?, ssh };
        let settings = SavedConnection {
            id,
            name: row.get(1)?,
            host: row.get(2)?,
            port: row.get(3)?,
            database: row.get(4)?,
            user: row.get(5)?,
            // Fall back to the strictest mode rather than a weaker one.
            ssl_mode: SslMode::parse(&row.get::<_, String>(6)?).unwrap_or(SslMode::VerifyFull),
            ca_cert: row.get(7)?,
            read_only: row.get(8)?,
            color: row.get(9)?,
            default_schema: row.get(10)?,
            has_password: encrypted.password.is_some(),
            ssh: servers.into_iter().rev().reduce(join),
        };
        Ok(Stored { settings, encrypted, cipher: self.cipher() })
    }

    fn read_connection(&self, db: &Connection, id: &str) -> Result<Option<Stored>> {
        let mut query = db.prepare_cached(&format!("{SELECT} WHERE id = ?1"))?;
        Ok(query.query_row([id], |row| self.stored(db, row)).optional()?)
    }

    /// Belongs into a transaction.
    fn write_connection(&self, db: &Connection, c: &SavedConnection, new: &Secrets) -> Result<()> {
        let saved = self.read_connection(db, &c.id)?;
        let old_password = saved.as_ref().and_then(|saved| saved.encrypted.password.clone());
        let password = self.choose(&c.id, &new.password, old_password)?;
        db.execute(
            "INSERT INTO connections (id, name, host, port, database, user, ssl_mode, ca_cert,
                                      read_only, color, default_schema, password)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT (id) DO UPDATE SET
                name = ?2, host = ?3, port = ?4, database = ?5, user = ?6, ssl_mode = ?7,
                ca_cert = ?8, read_only = ?9, color = ?10, default_schema = ?11, password = ?12",
            params![
                c.id,
                c.name,
                c.host,
                c.port,
                c.database,
                c.user,
                c.ssl_mode.as_str(),
                c.ca_cert,
                c.read_only,
                c.color,
                c.default_schema,
                password,
            ],
        )?;
        db.execute("DELETE FROM ssh_servers WHERE connection_id = ?1", [&c.id])?;
        for (position, server) in c.ssh.iter().flat_map(SavedSsh::back).enumerate() {
            let old = saved.as_ref().map(|saved| saved.encrypted_for(server)).unwrap_or_default();
            let new = new.ssh(position);
            let choose = |name, new: &Option<Secret>, old| {
                self.choose(&server.purpose(&c.id, name), new, old)
            };
            let secrets = match server.login {
                SshLogin::Password => EncryptedSsh {
                    password: choose(PASSWORD, &new.password, old.password)?,
                    ..EncryptedSsh::default()
                },
                SshLogin::Key => EncryptedSsh {
                    password: None,
                    private_key: choose(PRIVATE_KEY, &new.private_key, old.private_key)?,
                    passphrase: {
                        let old = old.passphrase.filter(|_| new.private_key.is_none());
                        choose(PASSPHRASE, &new.passphrase, old)?
                    },
                },
            };
            db.execute(
                "INSERT INTO ssh_servers (connection_id, position, host, port, user, login,
                                          password, private_key, passphrase, approved_key)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    c.id,
                    position as i64,
                    server.host,
                    server.port,
                    server.user,
                    server.login.as_str(),
                    secrets.password,
                    secrets.private_key,
                    secrets.passphrase,
                    server.approved.as_ref().map(host_key::write).unwrap_or_default(),
                ],
            )?;
        }
        Ok(())
    }

    fn choose(
        &self,
        purpose: &str,
        new: &Option<Secret>,
        old: Option<Vec<u8>>,
    ) -> Result<Option<Vec<u8>>> {
        match new.as_ref().map(|secret| secret.expose().as_str()) {
            None => Ok(old),
            Some("") => Ok(None),
            Some(secret) => Ok(Some(self.cipher.encrypt(purpose, secret)?)),
        }
    }

    pub fn delete_connection(&self, id: &str) -> Result<()> {
        let mut db = self.db();
        let tx = db.transaction()?;
        tx.execute("DELETE FROM tabs WHERE connection_id = ?1", [id])?;
        tx.execute("DELETE FROM history WHERE connection_id = ?1", [id])?;
        // Saved queries are the user's work and may fit another connection.
        tx.execute("UPDATE saved_queries SET connection_id = NULL WHERE connection_id = ?1", [id])?;
        let diagrams = format!("diagram.{id}.");
        tx.execute("DELETE FROM settings WHERE substr(name, 1, length(?1)) = ?1", [diagrams])?;
        tx.execute("DELETE FROM ssh_servers WHERE connection_id = ?1", [id])?;
        tx.execute("DELETE FROM connections WHERE id = ?1", [id])?;
        Ok(tx.commit()?)
    }
}

fn ssh_server(row: &Row) -> rusqlite::Result<(SavedSsh, EncryptedSsh)> {
    let encrypted =
        EncryptedSsh { password: row.get(5)?, private_key: row.get(6)?, passphrase: row.get(7)? };
    let server = SavedSsh {
        host: row.get(0)?,
        port: row.get(1)?,
        user: row.get(2)?,
        // Fall back to the way that does not send a secret.
        login: match row.get::<_, String>(3)?.as_str() {
            "password" => SshLogin::Password,
            _ => SshLogin::Key,
        },
        approved: host_key::read(&row.get::<_, String>(4)?).ok(),
        has_password: encrypted.password.is_some(),
        has_private_key: encrypted.private_key.is_some(),
        has_passphrase: encrypted.passphrase.is_some(),
        through: None,
    };
    Ok((server, encrypted))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What was saved before there were jump hosts must stay readable.
    #[test]
    fn a_purpose_names_the_whole_way() {
        let server = |host: &str, port, through| SavedSsh {
            host: host.into(),
            port,
            user: "ana".into(),
            login: SshLogin::Key,
            approved: None,
            has_password: false,
            has_private_key: false,
            has_passphrase: false,
            through,
        };
        let first = server("a", 22, None);
        assert_eq!(first.purpose("c1", PASSWORD), r#"["ssh","c1","password","a",22,"ana"]"#);
        let second = server("b", 23, Some(Box::new(first)));
        assert_eq!(
            second.purpose("c1", PRIVATE_KEY),
            r#"["ssh","c1","private_key","b",23,"ana","a",22,"ana"]"#
        );
    }
}
