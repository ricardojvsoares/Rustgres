//! Saved connections, tabs, history, queries and settings, in SQLite.
//!
//! Calls block, so async code must use `spawn_blocking`.

mod connections;
mod crypto;
mod history;
mod saved;
mod upgrade;

use crate::secret::{Secret, reveal};
pub use connections::{SavedConnection, SavedSsh, Secrets, SshLogin, SshSecrets, SslMode, Stored};
pub(crate) use crypto::Cipher;
pub use history::{HistoryFilter, HistoryItem, HistoryStatus, NewHistory, QueryStatistics};
use rusqlite::{Connection, OptionalExtension, Row, params};
pub use saved::{NewSavedQuery, SavedQuery};
use serde::Serialize;
use std::{
    fmt,
    path::Path,
    sync::{Mutex, MutexGuard, PoisonError},
};

#[derive(Debug)]
pub enum StoreError {
    /// The key does not match the one that encrypted a secret.
    WrongKey,
    Other(String),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            StoreError::WrongKey => f.write_str(
                "The saved secrets cannot be decrypted, because the encryption key has changed. \
                 Restore the original key, or enter them again. What you enter now is lost if you \
                 restore the key later.",
            ),
            StoreError::Other(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for StoreError {}

impl From<rusqlite::Error> for StoreError {
    fn from(e: rusqlite::Error) -> Self {
        StoreError::Other(format!("Cannot use saved data: {e}"))
    }
}

type Result<T> = std::result::Result<T, StoreError>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EditorTab {
    pub id: String,
    pub connection_id: String,
    pub title: String,
    #[serde(serialize_with = "reveal")]
    pub sql: Secret,
    pub position: i64,
    /// Counts saves, so that two windows cannot overwrite each other unnoticed.
    pub revision: i64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum SaveTab {
    Saved { revision: i64 },
    Conflict { current: EditorTab },
}

pub struct Store {
    db: Mutex<Connection>,
    cipher: Cipher,
}

impl Store {
    pub fn open(dir: &Path, key: Option<[u8; 32]>) -> Result<Store> {
        check_writable(dir)?;
        let file = dir.join("key");
        let (key, problem) = match key {
            Some(key) => (key, "RUSTGRES_KEY is not the key they were saved with".to_owned()),
            None if file.exists() => {
                let problem = format!("{} is not the key they were saved with", file.display());
                (crypto::load_key(&file)?, problem)
            }
            None => {
                let problem = format!("the key file {} is missing", file.display());
                (crypto::create_key(&file)?, problem)
            }
        };
        let path = dir.join("rustgres.db");
        keep_private(&path)?;
        let mut db = Connection::open(path)?;
        // Exclusive locking avoids shared memory, which some mounted volumes do not support.
        db.execute_batch(
            "PRAGMA locking_mode = EXCLUSIVE;
             PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA cache_size = -1024;",
        )?;
        // The image has no other folder that can be written to, and what is stored should not get
        // into one.
        db.pragma_update(None, "temp_store_directory", dir.to_string_lossy())?;
        upgrade::run(&mut db)?;
        let store = Store { db: Mutex::new(db), cipher: Cipher::new(key) };
        // Everything else can still be used, so this does not stop the start.
        if store.has_unreadable_secrets()? {
            eprintln!(
                "Some saved passwords or keys cannot be read, because {problem}. To get them back, \
                 stop Rustgres, put the old key file back or set RUSTGRES_KEY as before, and start it \
                 again. Do that before you save new ones: they are encrypted with the new key, and \
                 cannot be read with the old one. If the old key is lost, enter them again."
            );
        }
        Ok(store)
    }

    pub(crate) fn cipher(&self) -> Cipher {
        self.cipher.clone()
    }

    fn db(&self) -> MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn list_tabs(&self) -> Result<Vec<EditorTab>> {
        let db = self.db();
        let mut query = db.prepare_cached(
            "SELECT id, connection_id, title, sql, position, revision FROM tabs ORDER BY position, id",
        )?;
        Ok(query.query_map([], tab_from_row)?.collect::<rusqlite::Result<_>>()?)
    }

    /// Saves a tab when `tab.revision` is the stored revision. New tabs start at 0.
    pub fn save_tab(&self, tab: &EditorTab) -> Result<SaveTab> {
        let mut db = self.db();
        let tx = db.transaction()?;
        let current = tx
            .query_row(
                "SELECT id, connection_id, title, sql, position, revision FROM tabs WHERE id = ?1",
                [&tab.id],
                tab_from_row,
            )
            .optional()?;
        if let Some(current) = current
            && current.revision != tab.revision
        {
            return Ok(SaveTab::Conflict { current });
        }
        let revision = tab.revision + 1;
        tx.execute(
            "INSERT INTO tabs (id, connection_id, title, sql, position, revision)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (id) DO UPDATE SET
                connection_id = ?2, title = ?3, sql = ?4, position = ?5, revision = ?6",
            params![tab.id, tab.connection_id, tab.title, tab.sql.expose(), tab.position, revision],
        )?;
        tx.commit()?;
        Ok(SaveTab::Saved { revision })
    }

    pub fn delete_tab(&self, id: &str) -> Result<()> {
        self.db().execute("DELETE FROM tabs WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn setting(&self, name: &str) -> Result<Option<String>> {
        let db = self.db();
        let value =
            db.query_row("SELECT value FROM settings WHERE name = ?1", [name], |row| row.get(0));
        Ok(value.optional()?)
    }

    pub fn set_setting(&self, name: &str, value: &str) -> Result<()> {
        self.db().execute(
            "INSERT INTO settings (name, value) VALUES (?1, ?2)
             ON CONFLICT (name) DO UPDATE SET value = ?2",
            [name, value],
        )?;
        Ok(())
    }
}

fn tab_from_row(row: &Row) -> rusqlite::Result<EditorTab> {
    Ok(EditorTab {
        id: row.get(0)?,
        connection_id: row.get(1)?,
        title: row.get(2)?,
        sql: Secret::new(row.get(3)?),
        position: row.get(4)?,
        revision: row.get(5)?,
    })
}

/// Lets only the owner read the file, because history may hold secrets. SQLite gives the files
/// beside it the same permissions.
fn keep_private(path: &Path) -> Result<()> {
    let io = |e: std::io::Error| StoreError::Other(format!("Cannot use {}: {e}", path.display()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(false);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let file = options.open(path).map_err(io)?;
    // Some mounted folders do not support permissions. That must not stop Rustgres.
    #[cfg(unix)]
    if let Err(e) = file.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600)) {
        eprintln!("Cannot make {} private: {e}", path.display());
    }
    drop(file);
    Ok(())
}

fn check_writable(dir: &Path) -> Result<()> {
    let probe = dir.join(".write-test");
    std::fs::create_dir_all(dir)
        .and_then(|()| std::fs::write(&probe, ""))
        .and_then(|()| std::fs::remove_file(&probe))
        .map_err(|e| {
            StoreError::Other(format!(
                "Cannot write to the data folder {}: {e}\n\
                 Rustgres runs as user 10001. Use a named volume, or give that user access to the \
                 mounted folder: chown 10001:10001 <folder>",
                dir.display()
            ))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pg::tunnel::host_key;

    const HOST_KEY: &str = "ssh-ed25519 \
    AAAAC3NzaC1lZDI1NTE5AAAAIK8xbCeNe2XJ8HXTPB/Gar95nRcc+NeRsltOoEnWjjXS";

    /// The image has no folder for them. Only large data needs one, and only there is it missed.
    #[test]
    fn temporary_files_have_a_folder() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path(), None).unwrap();
        let ask = "PRAGMA temp_store_directory";
        // It counts for the whole process, so it can be the folder of another test.
        let folder: String = store.db().query_row(ask, [], |row| row.get(0)).unwrap();
        assert!(!folder.is_empty());
    }

    #[test]
    fn every_secret_of_every_connection_needs_the_key() {
        let text = || {
            let mut bytes = [0; 8];
            getrandom::fill(&mut bytes).unwrap();
            Some(Secret::from(u64::from_be_bytes(bytes).to_string()))
        };
        let by_password = || SshSecrets { password: text(), ..SshSecrets::default() };
        let by_key = || SshSecrets { private_key: text(), ..SshSecrets::default() };
        let of = |ssh| Secrets { ssh, ..Secrets::default() };
        let none = SshSecrets::default;
        let kinds = [
            (SshLogin::Password, Secrets { password: text(), ..Secrets::default() }),
            (SshLogin::Password, of(vec![by_password()])),
            (SshLogin::Key, of(vec![by_key()])),
            // Those of the jump host.
            (SshLogin::Password, of(vec![none(), by_password()])),
            (SshLogin::Key, of(vec![none(), by_key()])),
        ];
        for (login, secrets) in kinds {
            let dir = tempfile::tempdir().unwrap();
            let store = Store::open(dir.path(), None).unwrap();
            store.save_connection(&connection("a", None), &Secrets::default()).unwrap();
            store.save_connection(&connection("b", Some(login)), &secrets).unwrap();
            assert!(!store.has_unreadable_secrets().unwrap());
            drop(store);
            std::fs::remove_file(dir.path().join("key")).unwrap();
            let store = Store::open(dir.path(), None).unwrap();
            assert!(store.has_unreadable_secrets().unwrap());
        }
    }

    /// With a login, it goes through a jump host too.
    fn connection(id: &str, login: Option<SshLogin>) -> SavedConnection {
        let server = |login, through| SavedSsh {
            host: "bastion".into(),
            port: 22,
            user: "ana".into(),
            login,
            approved: Some(host_key::read(HOST_KEY).unwrap()),
            has_password: false,
            has_private_key: false,
            has_passphrase: false,
            through,
        };
        SavedConnection {
            id: id.into(),
            name: id.into(),
            host: "db".into(),
            port: 5432,
            database: "shop".into(),
            user: "ana".into(),
            ssl_mode: SslMode::Disable,
            ca_cert: None,
            read_only: false,
            color: None,
            default_schema: None,
            has_password: false,
            ssh: login.map(|login| server(login, Some(Box::new(server(login, None))))),
        }
    }
}
