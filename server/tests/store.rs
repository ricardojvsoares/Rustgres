use rustgres::store::{
    EditorTab, HistoryFilter, HistoryStatus, NewHistory, NewSavedQuery, SaveTab, SavedConnection,
    SslMode, Store, StoreError,
};
use std::path::Path;

const KEY: Option<[u8; 32]> = Some([7; 32]);
const PASSWORD: &str = "correct-horse-battery";

fn connection(id: &str) -> SavedConnection {
    SavedConnection {
        id: id.into(),
        name: format!("name {id}"),
        host: "db".into(),
        port: 5432,
        database: "shop".into(),
        user: "me".into(),
        ssl_mode: SslMode::VerifyFull,
        ca_cert: Some("PEM".into()),
        read_only: true,
        color: Some("green".into()),
        default_schema: Some("sales".into()),
        has_password: false,
    }
}

fn tab(id: &str, sql: &str, revision: i64) -> EditorTab {
    EditorTab {
        id: id.into(),
        connection_id: "a".into(),
        title: "query1".into(),
        sql: sql.into(),
        position: 0,
        revision,
    }
}

fn ran(connection: &str, sql: &str) -> NewHistory {
    NewHistory {
        connection_id: connection.into(),
        sql: sql.into(),
        ms: Some(5),
        rows: Some(1),
        rows_partial: false,
        status: HistoryStatus::Ok,
        error: None,
    }
}

fn search(connection: &str, query: &str) -> HistoryFilter {
    HistoryFilter {
        connection_id: Some(connection.into()),
        query: query.into(),
        ..HistoryFilter::default()
    }
}

fn contains(dir: &Path, needle: &str) -> bool {
    std::fs::read_dir(dir).unwrap().any(|file| {
        let bytes = std::fs::read(file.unwrap().path()).unwrap();
        bytes.windows(needle.len()).any(|w| w == needle.as_bytes())
    })
}

#[test]
fn password_round_trips_and_is_not_on_disk_in_clear() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path(), KEY).unwrap();
    store.save_connection(&connection("a"), Some(PASSWORD)).unwrap();
    assert_eq!(store.connection_password("a").unwrap().as_deref(), Some(PASSWORD));
    assert!(contains(dir.path(), "name a"), "the scan must see stored data");
    assert!(!contains(dir.path(), PASSWORD));
}

#[test]
fn connection_fields_round_trip_and_none_keeps_the_password() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path(), KEY).unwrap();
    store.save_connection(&connection("a"), Some(PASSWORD)).unwrap();
    let mut changed = connection("a");
    changed.name = "new".into();
    store.save_connection(&changed, None).unwrap();
    changed.has_password = true;
    assert_eq!(store.list_connections().unwrap(), [changed]);
    assert_eq!(store.connection_password("a").unwrap().as_deref(), Some(PASSWORD));
    store.save_connection(&connection("a"), Some("")).unwrap();
    assert_eq!(store.connection_password("a").unwrap(), None);
    assert!(!store.list_connections().unwrap()[0].has_password);
}

#[test]
fn list_never_contains_password() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path(), KEY).unwrap();
    store.save_connection(&connection("a"), Some(PASSWORD)).unwrap();
    let json = serde_json::to_string(&store.list_connections().unwrap()).unwrap();
    assert!(json.contains("\"hasPassword\":true"), "{json}");
    assert!(!json.contains(PASSWORD));
}

#[test]
fn generated_key_survives_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    Store::open(dir.path(), None).unwrap().save_connection(&connection("a"), Some("p")).unwrap();
    let store = Store::open(dir.path(), None).unwrap();
    assert_eq!(store.connection_password("a").unwrap().as_deref(), Some("p"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.path().join("key")).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

#[test]
fn wrong_key_gives_clear_error() {
    let dir = tempfile::tempdir().unwrap();
    Store::open(dir.path(), KEY).unwrap().save_connection(&connection("a"), Some("p")).unwrap();
    let store = Store::open(dir.path(), Some([8; 32])).unwrap();
    assert!(matches!(store.connection_password("a"), Err(StoreError::WrongKey)));
    assert_eq!(store.list_connections().unwrap().len(), 1);
}

#[test]
fn ciphertext_is_bound_to_its_connection() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path(), KEY).unwrap();
    store.save_connection(&connection("a"), Some("p")).unwrap();
    store.save_connection(&connection("b"), Some("q")).unwrap();
    drop(store);
    rusqlite::Connection::open(dir.path().join("rustgres.db"))
        .unwrap()
        .execute(
            "UPDATE connections SET password = (SELECT password FROM connections WHERE id = 'a')
             WHERE id = 'b'",
            [],
        )
        .unwrap();
    let store = Store::open(dir.path(), KEY).unwrap();
    assert_eq!(store.connection_password("a").unwrap().as_deref(), Some("p"));
    assert!(store.connection_password("b").is_err());
}

#[test]
fn history_keeps_the_newest_1000_per_connection_and_what_is_pinned() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path(), KEY).unwrap();
    store.add_history(&ran("other", "select 'other'")).unwrap();
    store.add_history(&ran("a", "select 'pinned'")).unwrap();
    let pinned = store.history(&search("a", "")).unwrap()[0].id;
    assert!(store.pin_history(pinned, true).unwrap());
    for i in 0..1005 {
        store.add_history(&ran("a", &format!("select {i}"))).unwrap();
    }
    let all = HistoryFilter { limit: 5000, ..search("a", "") };
    let items = store.history(&all).unwrap();
    assert_eq!(items.len(), 1001);
    assert_eq!((items[0].sql.as_str(), items[999].sql.as_str()), ("select 1004", "select 5"));
    assert!(items[1000].pinned);

    assert_eq!(store.clear_history(Some("a"), false).unwrap(), 1000);
    assert_eq!(store.history(&all).unwrap().len(), 1);
    assert_eq!(store.clear_history(Some("a"), true).unwrap(), 1);
    assert_eq!(store.history(&search("other", "")).unwrap().len(), 1);
    assert_eq!(store.clear_history(None, false).unwrap(), 1);
}

#[test]
fn history_search_treats_percent_literally() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path(), KEY).unwrap();
    store.add_history(&ran("a", "SELECT 10 % 3")).unwrap();
    store.add_history(&ran("a", "select 1")).unwrap();
    assert_eq!(store.history(&search("a", "%")).unwrap().len(), 1);
    assert_eq!(store.history(&search("a", "select")).unwrap().len(), 2);
}

#[test]
fn history_is_filtered_by_connection_status_and_pin_and_read_in_parts() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path(), KEY).unwrap();
    store.add_history(&ran("a", "select 1")).unwrap();
    let failed = NewHistory {
        status: HistoryStatus::Failed,
        error: Some("boom".into()),
        rows: None,
        ..ran("b", "select nope")
    };
    store.add_history(&failed).unwrap();
    let cancelled = NewHistory { status: HistoryStatus::Cancelled, ..ran("b", "select 2") };
    store.add_history(&cancelled).unwrap();

    let sql = |filter: &HistoryFilter| -> Vec<String> {
        store.history(filter).unwrap().into_iter().map(|item| item.sql).collect()
    };
    let everything = HistoryFilter::default();
    assert_eq!(sql(&everything), ["select 2", "select nope", "select 1"]);
    let status = HistoryFilter { status: Some(HistoryStatus::Failed), ..everything.clone() };
    assert_eq!(sql(&status), ["select nope"]);
    let found = &store.history(&status).unwrap()[0];
    assert_eq!((found.error.as_deref(), found.connection_id.as_str()), (Some("boom"), "b"));
    assert!(sql(&HistoryFilter { pinned: true, ..everything.clone() }).is_empty());
    let first = store.history(&HistoryFilter { limit: 1, ..everything.clone() }).unwrap();
    let rest = HistoryFilter { before: Some(first[0].id), ..everything.clone() };
    assert_eq!(sql(&rest), ["select nope", "select 1"]);

    assert!(store.delete_history(first[0].id).unwrap());
    assert!(!store.delete_history(first[0].id).unwrap());
    assert!(!store.pin_history(first[0].id, true).unwrap());
    assert_eq!(sql(&everything).len(), 2);
}

#[test]
fn history_never_holds_a_password() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path(), KEY).unwrap();
    let entry = NewHistory {
        error: Some(format!("syntax error at or near \"{PASSWORD}\"").into()),
        ..ran("a", &format!("alter role me password '{PASSWORD}'"))
    };
    store.add_history(&entry).unwrap();
    let item = &store.history(&search("a", "")).unwrap()[0];
    assert_eq!(item.sql, "alter role me password '***'");
    assert_eq!(item.error.as_deref(), Some("syntax error at or near \"***\""));
    assert!(item.masked, "it must not run again as it is");
    store.add_history(&ran("a", "alter role me password '***'")).unwrap();
    assert!(store.history(&search("a", "")).unwrap()[0].masked);
    assert!(store.statistics("a").unwrap()[0].masked);
    store.add_history(&ran("a", "select 1")).unwrap();
    assert!(!store.history(&search("a", "")).unwrap()[0].masked);
    assert_eq!(store.history(&search("a", "SYNTAX")).unwrap().len(), 1, "errors are searched");
    assert!(contains(dir.path(), "alter role me"), "the scan must see stored data");
    assert!(!contains(dir.path(), PASSWORD));
}

#[test]
fn statistics_come_from_finished_runs() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path(), KEY).unwrap();
    for ms in [10, 20, 60] {
        let entry = NewHistory { ms: Some(ms), rows: Some(ms * 2), ..ran("a", "select 1") };
        store.add_history(&entry).unwrap();
    }
    let failed =
        NewHistory { status: HistoryStatus::Failed, ms: Some(9000), ..ran("a", "select 1") };
    store.add_history(&failed).unwrap();
    store.add_history(&ran("a", "select 2")).unwrap();
    store.add_history(&ran("b", "select 1")).unwrap();

    let stats = store.statistics("a").unwrap();
    assert_eq!(stats.len(), 2);
    assert_eq!(stats[0].sql, "select 2", "the latest comes first");
    let s = &stats[1];
    assert_eq!((s.runs, s.succeeded, s.failed, s.cancelled), (4, 3, 1, 0));
    assert_eq!((s.min_ms, s.average_ms, s.max_ms), (Some(10), Some(30.0), Some(60)));
    assert_eq!(s.last_rows, Some(120));
    let runs = store.runs("a", "select 1").unwrap();
    assert_eq!(runs.iter().map(|run| run.ms).collect::<Vec<_>>(), [9000, 60, 20, 10].map(Some));
}

#[test]
fn saved_queries_round_trip_and_outlive_their_connection() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path(), KEY).unwrap();
    store.save_connection(&connection("a"), None).unwrap();
    let query = NewSavedQuery {
        name: "Late orders".into(),
        folder: "Reports".into(),
        sql: "select 1".into(),
        favorite: true,
        connection_id: Some("a".into()),
    };
    let saved = store.create_saved_query(&query).unwrap();
    assert_eq!((saved.name.as_str(), saved.folder.as_str()), ("Late orders", "Reports"));
    let changed = NewSavedQuery { name: "Early orders".into(), favorite: false, ..query };
    let updated = store.update_saved_query(saved.id, &changed).unwrap().unwrap();
    assert_eq!((updated.id, updated.name.as_str()), (saved.id, "Early orders"));
    assert!(!updated.favorite);
    assert!(store.update_saved_query(999, &changed).unwrap().is_none());

    store.delete_connection("a").unwrap();
    let list = store.saved_queries().unwrap();
    assert_eq!((list.len(), &list[0].connection_id), (1, &None));
    assert!(store.delete_saved_query(saved.id).unwrap());
    assert!(store.saved_queries().unwrap().is_empty());
}

/// The tables as the first release made them.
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

#[test]
fn data_from_the_first_release_is_upgraded() {
    let dir = tempfile::tempdir().unwrap();
    let old = rusqlite::Connection::open(dir.path().join("rustgres.db")).unwrap();
    old.execute_batch(VERSION_1).unwrap();
    drop(old);

    for _ in 0..2 {
        let store = Store::open(dir.path(), KEY).unwrap();
        let connections = store.list_connections().unwrap();
        assert_eq!((connections[0].name.as_str(), &connections[0].default_schema), ("shop", &None));
        assert_eq!(connections[0].color.as_deref(), Some("red"));
        assert_eq!(store.list_tabs().unwrap()[0].revision, 3);
        assert_eq!(store.setting("theme").unwrap().as_deref(), Some("dark"));
        let items = store.history(&search("a", "")).unwrap();
        let status: Vec<_> = items.iter().map(|item| item.status).collect();
        use HistoryStatus::{Cancelled, Failed, Ok};
        assert_eq!(status, [Cancelled, Failed, Cancelled, Failed, Ok]);
        assert_eq!(items[1].sql, "create role x password '***'");
        assert_eq!(items[1].error.as_deref(), Some("near ***"));
        assert_eq!((items[1].masked, items[4].masked), (true, false));
        assert!(!contains(dir.path(), "hunter2"));
        assert_eq!((items[4].ms, items[4].rows, items[4].pinned), (Some(7), None, false));
        assert!(store.saved_queries().unwrap().is_empty());
    }
}

#[test]
fn data_from_a_newer_release_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    drop(Store::open(dir.path(), KEY).unwrap());
    let db = rusqlite::Connection::open(dir.path().join("rustgres.db")).unwrap();
    db.execute_batch("PRAGMA user_version = 99").unwrap();
    drop(db);
    let message = Store::open(dir.path(), KEY).err().unwrap().to_string();
    assert!(message.contains("newer version"), "{message}");
}

/// A later version may add columns, which must not change what is saved in the present ones.
#[test]
fn saving_names_the_columns_it_fills() {
    let dir = tempfile::tempdir().unwrap();
    drop(Store::open(dir.path(), KEY).unwrap());
    let db = rusqlite::Connection::open(dir.path().join("rustgres.db")).unwrap();
    db.execute_batch(
        "ALTER TABLE tabs ADD COLUMN more TEXT; ALTER TABLE settings ADD COLUMN more TEXT",
    )
    .unwrap();
    drop(db);
    let store = Store::open(dir.path(), KEY).unwrap();
    assert_eq!(store.save_tab(&tab("t", "one", 0)).unwrap(), SaveTab::Saved { revision: 1 });
    assert_eq!(store.list_tabs().unwrap(), [tab("t", "one", 1)]);
    store.set_setting("theme", "dark").unwrap();
    assert_eq!(store.setting("theme").unwrap().as_deref(), Some("dark"));
}

#[test]
fn stale_revision_is_a_conflict() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path(), KEY).unwrap();
    assert_eq!(store.save_tab(&tab("t", "one", 0)).unwrap(), SaveTab::Saved { revision: 1 });
    let current = tab("t", "one", 1);
    assert_eq!(
        store.save_tab(&tab("t", "two", 0)).unwrap(),
        SaveTab::Conflict { current: current.clone() }
    );
    assert_eq!(store.list_tabs().unwrap(), [current]);
    assert_eq!(store.save_tab(&tab("t", "two", 1)).unwrap(), SaveTab::Saved { revision: 2 });
}

#[test]
fn deleting_a_connection_deletes_its_tabs_and_history() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path(), KEY).unwrap();
    store.save_connection(&connection("a"), None).unwrap();
    store.save_tab(&tab("t", "one", 0)).unwrap();
    store.add_history(&ran("a", "x")).unwrap();
    store.set_setting("diagram.a.public", "{}").unwrap();
    store.set_setting("diagram.ab.public", "{}").unwrap();
    store.delete_connection("a").unwrap();
    assert!(store.list_connections().unwrap().is_empty());
    assert!(store.list_tabs().unwrap().is_empty());
    assert!(store.history(&search("a", "")).unwrap().is_empty());
    assert_eq!(store.setting("diagram.a.public").unwrap(), None);
    assert!(store.setting("diagram.ab.public").unwrap().is_some());
}

#[test]
fn settings_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path(), KEY).unwrap();
    assert_eq!(store.setting("theme").unwrap(), None);
    store.set_setting("theme", "dark").unwrap();
    store.set_setting("theme", "light").unwrap();
    assert_eq!(store.setting("theme").unwrap().as_deref(), Some("light"));
}

#[test]
fn unwritable_dir_names_path_and_fix() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("file");
    std::fs::write(&file, "").unwrap();
    let path = file.join("data");
    let message = Store::open(&path, None).err().unwrap().to_string();
    assert!(message.contains(path.to_str().unwrap()), "{message}");
    assert!(message.contains("10001"), "{message}");
}

#[cfg(unix)]
#[test]
fn only_the_owner_can_read_saved_data() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let check = || {
        for file in std::fs::read_dir(dir.path()).unwrap() {
            let file = file.unwrap();
            let mode = file.metadata().unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "{:?}", file.file_name());
        }
    };
    let store = Store::open(dir.path(), None).unwrap();
    store.set_setting("theme", "dark").unwrap();
    assert!(dir.path().join("rustgres.db-wal").exists());
    check();
    drop(store);
    // Files made by an earlier version are corrected.
    let db = dir.path().join("rustgres.db");
    std::fs::set_permissions(&db, PermissionsExt::from_mode(0o644)).unwrap();
    let store = Store::open(dir.path(), None).unwrap();
    store.set_setting("theme", "light").unwrap();
    check();
}
