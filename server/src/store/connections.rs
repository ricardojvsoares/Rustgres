//! Saved connections, the SSH servers on the way to them, and the secrets of both.

use super::{Cipher, Result, Store, StoreError};
use crate::{pg::tunnel::host_key, secret::Secret};
use rusqlite::{Connection, OptionalExtension, Row, params};
use russh::keys::PublicKey;
use serde::{Deserialize, Serialize, Serializer};
use serde_json::json;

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
    /// Whether secrets that were entered for this server are for the other one too.
    pub fn is_same_login(&self, other: &SavedSsh) -> bool {
        (&self.host, self.port, &self.user) == (&other.host, other.port, &other.user)
    }

    /// Two different ones never read the same, and none reads like the id of a connection.
    fn purpose(&self, connection: &str, secret: &str) -> String {
        json!(["ssh", connection, secret, self.host, self.port, self.user]).to_string()
    }
}

/// What to do with the secrets when saving: `None` keeps the saved one, and an empty one removes it.
#[derive(Debug, Clone, Default)]
pub struct Secrets {
    /// The database's.
    pub password: Option<Secret>,
    pub ssh_password: Option<Secret>,
    /// A new key also removes the saved passphrase.
    pub private_key: Option<Secret>,
    pub passphrase: Option<Secret>,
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
    ssh: EncryptedSsh,
}

#[derive(Default)]
struct EncryptedSsh {
    password: Option<Vec<u8>>,
    private_key: Option<Vec<u8>>,
    passphrase: Option<Vec<u8>>,
}

const PASSWORD: &str = "password";
const PRIVATE_KEY: &str = "private_key";
const PASSPHRASE: &str = "passphrase";

impl Stored {
    /// The database's.
    pub fn password(&self) -> Result<Option<Secret>> {
        self.decrypt(&self.settings.id, &self.encrypted.password)
    }

    pub fn ssh_password(&self) -> Result<Option<Secret>> {
        self.decrypt_ssh(PASSWORD, &self.encrypted.ssh.password)
    }

    pub fn private_key(&self) -> Result<Option<Secret>> {
        self.decrypt_ssh(PRIVATE_KEY, &self.encrypted.ssh.private_key)
    }

    pub fn passphrase(&self) -> Result<Option<Secret>> {
        self.decrypt_ssh(PASSPHRASE, &self.encrypted.ssh.passphrase)
    }

    fn decrypt_ssh(&self, name: &str, secret: &Option<Vec<u8>>) -> Result<Option<Secret>> {
        let Some(ssh) = &self.settings.ssh else { return Ok(None) };
        self.decrypt(&ssh.purpose(&self.settings.id, name), secret)
    }

    fn decrypt(&self, purpose: &str, secret: &Option<Vec<u8>>) -> Result<Option<Secret>> {
        let Some(secret) = secret else { return Ok(None) };
        Ok(Some(self.cipher.decrypt(purpose, secret)?.into()))
    }
}

const SELECT: &str =
    "SELECT id, name, c.host, c.port, database, c.user, ssl_mode, ca_cert, read_only, color,
            default_schema, c.password, s.host, s.port, s.user, login, approved_key, s.password,
            private_key, passphrase
     FROM connections c LEFT JOIN ssh_servers s ON connection_id = id AND position = 0";

impl Store {
    pub fn list_connections(&self) -> Result<Vec<SavedConnection>> {
        let db = self.db();
        let mut query = db.prepare_cached(&format!("{SELECT} ORDER BY name COLLATE NOCASE, id"))?;
        let rows = query.query_map([], |row| Ok(self.stored(row)?.settings))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Whether a secret was encrypted with another key.
    pub(super) fn has_unreadable_secrets(&self) -> Result<bool> {
        let db = self.db();
        let mut query = db.prepare(SELECT)?;
        let stored = query.query_map([], |row| self.stored(row))?;
        let reads =
            [Stored::password, Stored::ssh_password, Stored::private_key, Stored::passphrase];
        for stored in stored {
            let stored = stored?;
            if reads.iter().any(|read| read(&stored).is_err()) {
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

    fn stored(&self, row: &Row) -> rusqlite::Result<Stored> {
        let encrypted = Encrypted {
            password: row.get(11)?,
            ssh: EncryptedSsh {
                password: row.get(17)?,
                private_key: row.get(18)?,
                passphrase: row.get(19)?,
            },
        };
        let ssh = match row.get(12)? {
            None => None,
            Some(host) => Some(SavedSsh {
                host,
                port: row.get(13)?,
                user: row.get(14)?,
                // Fall back to the way that does not send a secret.
                login: match row.get::<_, String>(15)?.as_str() {
                    "password" => SshLogin::Password,
                    _ => SshLogin::Key,
                },
                approved: host_key::read(&row.get::<_, String>(16)?).ok(),
                has_password: encrypted.ssh.password.is_some(),
                has_private_key: encrypted.ssh.private_key.is_some(),
                has_passphrase: encrypted.ssh.passphrase.is_some(),
            }),
        };
        let settings = SavedConnection {
            id: row.get(0)?,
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
            ssh,
        };
        Ok(Stored { settings, encrypted, cipher: self.cipher() })
    }

    fn read_connection(&self, db: &Connection, id: &str) -> Result<Option<Stored>> {
        let mut query = db.prepare_cached(&format!("{SELECT} WHERE id = ?1"))?;
        Ok(query.query_row([id], |row| self.stored(row)).optional()?)
    }

    /// Belongs into a transaction.
    fn write_connection(&self, db: &Connection, c: &SavedConnection, new: &Secrets) -> Result<()> {
        let saved = self.read_connection(db, &c.id)?;
        let (saved_ssh, encrypted) = match saved {
            Some(saved) => (saved.settings.ssh, saved.encrypted),
            None => Default::default(),
        };
        let password = self.choose(&c.id, &new.password, encrypted.password)?;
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
        let Some(ssh) = &c.ssh else { return Ok(()) };
        // What was encrypted for another server cannot be read for this one.
        let is_same = saved_ssh.is_some_and(|saved| saved.is_same_login(ssh));
        let old = if is_same { encrypted.ssh } else { EncryptedSsh::default() };
        let choose =
            |name, new: &Option<Secret>, old| self.choose(&ssh.purpose(&c.id, name), new, old);
        let secrets = match ssh.login {
            SshLogin::Password => EncryptedSsh {
                password: choose(PASSWORD, &new.ssh_password, old.password)?,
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
            "INSERT INTO ssh_servers (connection_id, position, host, port, user, login, password,
                                      private_key, passphrase, approved_key)
             VALUES (?1, 0, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                c.id,
                ssh.host,
                ssh.port,
                ssh.user,
                ssh.login.as_str(),
                secrets.password,
                secrets.private_key,
                secrets.passphrase,
                ssh.approved.as_ref().map(host_key::write).unwrap_or_default(),
            ],
        )?;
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
