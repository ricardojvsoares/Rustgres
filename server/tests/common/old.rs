//! Stored data of earlier releases.

use std::path::Path;

/// The tables as the first release made them.
pub const VERSION_1: &str = "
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
PRAGMA user_version = 1;
INSERT INTO connections VALUES ('a', 'shop', 'db', 5432, 'shop', 'me', 'require', NULL, 0, 'red', NULL);
INSERT INTO tabs VALUES ('t', 'a', 'query1', 'select 1', 0, 3);
INSERT INTO settings VALUES ('theme', 'dark');
INSERT INTO history (connection_id, sql, ms, error) VALUES
    ('a', 'select 1', 7, NULL),
    ('a', 'select nope', NULL, 'column does not exist'),
    ('a', 'select pg_sleep(9)', NULL, 'Stopped before it finished.'),
    ('a', 'create role x password ''hunter2''', 1, 'near hunter2'),
    ('a', 'select 2', NULL, 'canceling statement due to user request');
";

/// What the release 0.2.0 made of them.
pub const VERSION_2: &str = "
ALTER TABLE connections ADD COLUMN default_schema TEXT;
ALTER TABLE history ADD COLUMN rows INTEGER;
ALTER TABLE history ADD COLUMN rows_partial INTEGER NOT NULL DEFAULT 0;
ALTER TABLE history ADD COLUMN status TEXT NOT NULL DEFAULT 'ok';
ALTER TABLE history ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0;
ALTER TABLE history ADD COLUMN masked INTEGER NOT NULL DEFAULT 0;
CREATE TABLE saved_queries (
    id INTEGER PRIMARY KEY, name TEXT NOT NULL, folder TEXT NOT NULL, sql TEXT NOT NULL,
    favorite INTEGER NOT NULL, connection_id TEXT,
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    updated_at INTEGER NOT NULL DEFAULT (unixepoch())
) STRICT;
PRAGMA user_version = 2;
INSERT INTO saved_queries (name, folder, sql, favorite, connection_id)
    VALUES ('Orders', 'Shop', 'select 3', 1, 'a');
UPDATE connections SET default_schema = 'sales',
    password = x'D175130ECC626C7D6C47357AF5DF01E20392ED0A26A10A910DA25F331F76A40A4E572E85499E0CF4F38110B8';
";

/// Whether any file in the folder has this text in it.
pub fn contains(dir: &Path, needle: &str) -> bool {
    std::fs::read_dir(dir).unwrap().any(|file| {
        let bytes = std::fs::read(file.unwrap().path()).unwrap();
        bytes.windows(needle.len()).any(|w| w == needle.as_bytes())
    })
}
