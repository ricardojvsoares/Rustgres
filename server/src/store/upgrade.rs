//! Creates the tables, and brings those of an earlier version up to date.

use super::{Result, StoreError, history::hide};
use crate::sql::mask_secrets;
use rusqlite::{Connection, OptionalExtension, Transaction, params};

/// What each version changes, in order. The first one creates the tables. Released steps must stay
/// as they are: a change to the tables is a new step at the end.
const STEPS: &[Step] = &[
    |tx| Ok(tx.execute_batch(VERSION_1)?),
    |tx| {
        tx.execute_batch(VERSION_2)?;
        mask_history(tx)
    },
    |tx| Ok(tx.execute_batch(VERSION_3)?),
];

type Step = fn(&Transaction) -> Result<()>;

const VERSION_1: &str = "
CREATE TABLE connections (
    id TEXT PRIMARY KEY, name TEXT NOT NULL, host TEXT NOT NULL, port INTEGER NOT NULL,
    database TEXT NOT NULL, user TEXT NOT NULL, ssl_mode TEXT NOT NULL, ca_cert TEXT,
    read_only INTEGER NOT NULL, color TEXT, password BLOB
) STRICT;
CREATE TABLE tabs (
    id TEXT PRIMARY KEY, connection_id TEXT NOT NULL, title TEXT NOT NULL, sql TEXT NOT NULL,
    position INTEGER NOT NULL, revision INTEGER NOT NULL
) STRICT;
CREATE TABLE history (
    id INTEGER PRIMARY KEY, connection_id TEXT NOT NULL, sql TEXT NOT NULL, ms INTEGER, error TEXT,
    at INTEGER NOT NULL DEFAULT (unixepoch())
) STRICT;
CREATE INDEX history_by_connection ON history (connection_id, id);
CREATE TABLE settings (name TEXT PRIMARY KEY, value TEXT NOT NULL) STRICT;
";

const VERSION_2: &str = "
ALTER TABLE connections ADD COLUMN default_schema TEXT;
ALTER TABLE history ADD COLUMN rows INTEGER;
-- Whether there were more rows than were counted.
ALTER TABLE history ADD COLUMN rows_partial INTEGER NOT NULL DEFAULT 0;
ALTER TABLE history ADD COLUMN status TEXT NOT NULL DEFAULT 'ok';
ALTER TABLE history ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0;
-- Whether a password was taken out of the text, which then no longer does the same.
ALTER TABLE history ADD COLUMN masked INTEGER NOT NULL DEFAULT 0;
UPDATE history SET status = CASE WHEN error IN ('Stopped before it finished.',
                                 'canceling statement due to user request') THEN 'cancelled'
                                 ELSE 'failed' END
WHERE error IS NOT NULL;
CREATE TABLE saved_queries (
    id INTEGER PRIMARY KEY, name TEXT NOT NULL, folder TEXT NOT NULL, sql TEXT NOT NULL,
    favorite INTEGER NOT NULL, connection_id TEXT,
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    updated_at INTEGER NOT NULL DEFAULT (unixepoch())
) STRICT;
";

const VERSION_3: &str = "
CREATE TABLE ssh_servers (
    connection_id TEXT NOT NULL,
    -- 0 reaches the database. Jump hosts come before it, with 1 and 2.
    position INTEGER NOT NULL,
    host TEXT NOT NULL, port INTEGER NOT NULL, user TEXT NOT NULL,
    login TEXT NOT NULL, password BLOB, private_key BLOB, passphrase BLOB,
    approved_key TEXT NOT NULL,
    PRIMARY KEY (connection_id, position)
) STRICT;
";

/// The setting that says that the file was written anew. The page cannot read or change it.
const CLEANED: &str = "cleaned";

pub fn run(db: &mut Connection) -> Result<()> {
    take(STEPS, db)?;
    if let Err(e) = clean(db) {
        // Everything else works, so this does not stop the start.
        eprintln!(
            "Cannot clean the saved data, so its file may still hold passwords from the history of \
             Rustgres 0.1. The data folder needs free space for two more copies of the file. \
             Rustgres tries again at its next start. {e}"
        );
    }
    Ok(())
}

/// Writes the file anew, once. Version 2 took the passwords out of the history, but the file still
/// holds the old text in space that is no longer used. 0.2 tried this only once, and said nothing
/// when it failed, so its data is cleaned too.
fn clean(db: &Connection) -> Result<()> {
    let ask = "SELECT 1 FROM settings WHERE name = ?1";
    if db.query_row(ask, [CLEANED], |_| Ok(())).optional()?.is_some() {
        return Ok(());
    }
    let written = db.execute_batch("VACUUM");
    // Only this changes the file itself. After a failure it gives back the space of the log.
    let busy: bool = db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))?;
    written?;
    if busy {
        return Err(StoreError::Other("Its file is in use.".into()));
    }
    db.execute("INSERT INTO settings (name, value) VALUES (?1, '')", [CLEANED])?;
    Ok(())
}

/// Takes the steps that the data has not been through yet. Does all of them or, if anything fails,
/// none of them.
fn take(steps: &[Step], db: &mut Connection) -> Result<()> {
    let version: u32 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    let latest = steps.len() as u32;
    if version == latest {
        return Ok(());
    }
    let Some(missing) = steps.get(version as usize..) else {
        return Err(StoreError::Other(
            "The saved data was written by a newer version of Rustgres.".into(),
        ));
    };
    let tx = db.transaction()?;
    for step in missing {
        step(&tx)?;
    }
    tx.pragma_update(None, "user_version", latest)?;
    Ok(tx.commit()?)
}

/// The first version stored statements as they were, with any passwords in them.
fn mask_history(tx: &Transaction) -> Result<()> {
    let mut query = tx.prepare("SELECT id, sql, error FROM history")?;
    let rows = query.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
    let rows: Vec<(i64, String, Option<String>)> = rows.collect::<rusqlite::Result<_>>()?;
    for (id, sql, error) in rows {
        let (masked, secrets) = mask_secrets(&sql);
        if !secrets.is_empty() {
            let error = error.map(|error| hide(error, &secrets));
            let update = "UPDATE history SET sql = ?2, error = ?3, masked = 1 WHERE id = ?1";
            tx.execute(update, params![id, masked, error])?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(db: &Connection) -> i64 {
        db.query_row("PRAGMA user_version", [], |row| row.get(0)).unwrap()
    }

    #[test]
    fn data_of_every_version_takes_only_the_steps_it_lacks() {
        let next: Step =
            |tx| Ok(tx.execute_batch("ALTER TABLE saved_queries ADD COLUMN next TEXT")?);
        let steps = [STEPS, &[next]].concat();
        for from in 0..=steps.len() {
            let mut db = Connection::open_in_memory().unwrap();
            take(&steps[..from], &mut db).unwrap();
            assert_eq!(version(&db), from as i64);
            take(&steps, &mut db).unwrap();
            assert_eq!(version(&db), steps.len() as i64);
            db.execute_batch("SELECT next FROM saved_queries").unwrap();
        }
    }

    #[test]
    fn only_a_cleaning_that_succeeded_is_the_last_one() {
        let mut db = Connection::open_in_memory().unwrap();
        take(STEPS, &mut db).unwrap();
        let cleaned = |db: &Connection| -> bool {
            let ask = "SELECT EXISTS (SELECT 1 FROM settings WHERE name = 'cleaned')";
            db.query_row(ask, [], |row| row.get(0)).unwrap()
        };
        // Like a full disk, a transaction makes it impossible.
        db.execute_batch("BEGIN").unwrap();
        assert!(clean(&db).is_err());
        db.execute_batch("COMMIT").unwrap();
        assert!(!cleaned(&db));
        run(&mut db).unwrap();
        assert!(cleaned(&db));
    }

    #[test]
    fn a_failed_step_undoes_the_ones_before_it() {
        let broken: Step = |tx| Ok(tx.execute_batch("ALTER TABLE nowhere ADD COLUMN a TEXT")?);
        let mut db = Connection::open_in_memory().unwrap();
        take(&STEPS[..1], &mut db).unwrap();
        assert!(take(&[STEPS, &[broken]].concat(), &mut db).is_err());
        assert_eq!(version(&db), 1);
        assert!(db.execute_batch("SELECT * FROM saved_queries").is_err());
    }
}
