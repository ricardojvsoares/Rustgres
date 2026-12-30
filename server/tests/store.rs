mod common;

use common::word;
use rustgres::{
    pg::tunnel::host_key,
    store::{
        EditorTab, HistoryFilter, HistoryStatus, NewHistory, NewSavedQuery, SaveTab,
        SavedConnection, SavedSsh, Secrets, SshLogin, SshSecrets, SslMode, Store, StoreError,
    },
};
use std::path::Path;

const KEY: Option<[u8; 32]> = Some([7; 32]);
const HOST_KEY: &str = "ssh-ed25519 \
    AAAAC3NzaC1lZDI1NTE5AAAAIK8xbCeNe2XJ8HXTPB/Gar95nRcc+NeRsltOoEnWjjXS";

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
        ssh: None,
    }
}

/// The connection behind an SSH server.
fn tunnelled(id: &str, login: SshLogin) -> SavedConnection {
    let ssh = SavedSsh {
        host: "bastion".into(),
        port: 22,
        user: "ana".into(),
        login,
        approved: Some(host_key::read(HOST_KEY).unwrap()),
        has_password: false,
        has_private_key: false,
        has_passphrase: false,
        through: None,
    };
    SavedConnection { ssh: Some(ssh), ..connection(id) }
}

/// Only the database's password.
fn just(password: &str) -> Secrets {
    Secrets { password: Some(password.into()), ..Secrets::default() }
}

fn key(private_key: &str, passphrase: Option<&str>) -> Secrets {
    let ssh = SshSecrets {
        password: None,
        private_key: Some(private_key.into()),
        passphrase: passphrase.map(Into::into),
    };
    Secrets { password: None, ssh: vec![ssh] }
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

/// The password that would be used now.
fn password(store: &Store, id: &str) -> Result<Option<String>, StoreError> {
    let secret = store.connection(id)?.expect("it is not saved").password()?;
    Ok(secret.map(|secret| secret.expose().clone()))
}

/// The secrets of the SSH server that would be used now: password, private key and passphrase.
fn ssh_secrets(store: &Store, id: &str) -> Result<[Option<String>; 3], StoreError> {
    let stored = store.connection(id)?.expect("it is not saved");
    let Some(server) = &stored.settings.ssh else { return Ok([None, None, None]) };
    let secrets =
        [stored.ssh_password(server)?, stored.private_key(server)?, stored.passphrase(server)?];
    Ok(secrets.map(|secret| secret.map(|secret| secret.expose().clone())))
}

fn has(ssh: &SavedConnection) -> [bool; 3] {
    let ssh = ssh.ssh.as_ref().unwrap();
    [ssh.has_password, ssh.has_private_key, ssh.has_passphrase]
}

fn some(texts: [&str; 3]) -> [Option<String>; 3] {
    texts.map(|text| (!text.is_empty()).then(|| text.into()))
}

fn contains(dir: &Path, needle: &str) -> bool {
    std::fs::read_dir(dir).unwrap().any(|file| {
        let bytes = std::fs::read(file.unwrap().path()).unwrap();
        bytes.windows(needle.len()).any(|w| w == needle.as_bytes())
    })
}

#[test]
fn password_round_trips_and_is_not_on_disk_in_clear() {
    let secret = word();
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path(), KEY).unwrap();
    store.save_connection(&connection("a"), &just(&secret)).unwrap();
    assert_eq!(password(&store, "a").unwrap().as_deref(), Some(secret.as_str()));
    assert!(contains(dir.path(), "name a"), "the scan must see stored data");
    assert!(!contains(dir.path(), &secret));
}

#[test]
fn connection_fields_round_trip_and_none_keeps_the_password() {
    let secret = word();
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path(), KEY).unwrap();
    store.save_connection(&connection("a"), &just(&secret)).unwrap();
    let mut changed = connection("a");
    changed.name = "new".into();
    store.save_connection(&changed, &Secrets::default()).unwrap();
    changed.has_password = true;
    assert_eq!(store.list_connections().unwrap(), [changed]);
    assert_eq!(password(&store, "a").unwrap().as_deref(), Some(secret.as_str()));
    let nothing = String::new();
    store.save_connection(&connection("a"), &just(&nothing)).unwrap();
    assert_eq!(password(&store, "a").unwrap(), None);
    assert!(!store.list_connections().unwrap()[0].has_password);
}

#[test]
fn list_never_contains_password() {
    let secret = word();
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path(), KEY).unwrap();
    store.save_connection(&connection("a"), &just(&secret)).unwrap();
    let json = serde_json::to_string(&store.list_connections().unwrap()).unwrap();
    assert!(json.contains("\"hasPassword\":true"), "{json}");
    assert!(!json.contains(&secret));
}

#[test]
fn generated_key_survives_a_restart() {
    let secret = word();
    let dir = tempfile::tempdir().unwrap();
    Store::open(dir.path(), None)
        .unwrap()
        .save_connection(&connection("a"), &just(&secret))
        .unwrap();
    let store = Store::open(dir.path(), None).unwrap();
    assert_eq!(password(&store, "a").unwrap().as_deref(), Some(secret.as_str()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.path().join("key")).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

#[test]
fn wrong_key_gives_clear_error() {
    let secret = word();
    let dir = tempfile::tempdir().unwrap();
    Store::open(dir.path(), KEY)
        .unwrap()
        .save_connection(&connection("a"), &just(&secret))
        .unwrap();
    let store = Store::open(dir.path(), Some([8; 32])).unwrap();
    let error = password(&store, "a").unwrap_err();
    assert!(matches!(error, StoreError::WrongKey));
    let message = "The saved secrets cannot be decrypted, because the encryption key has changed. \
                   Restore the original key, or enter them again.";
    assert_eq!(error.to_string(), message);
    assert_eq!(store.list_connections().unwrap().len(), 1);
}

#[test]
fn ciphertext_is_bound_to_its_connection() {
    let secret = word();
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path(), KEY).unwrap();
    store.save_connection(&connection("a"), &just(&secret)).unwrap();
    store.save_connection(&connection("b"), &just(&word())).unwrap();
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
    assert_eq!(password(&store, "a").unwrap().as_deref(), Some(secret.as_str()));
    assert!(password(&store, "b").is_err());
}

#[test]
fn an_ssh_server_round_trips_and_its_secrets_are_not_on_disk_in_clear() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path(), KEY).unwrap();
    let secrets =
        Secrets { password: Some("db".into()), ..key("the-private-key", Some("open-it")) };
    let mut saved = tunnelled("a", SshLogin::Key);
    store.save_connection(&saved, &secrets).unwrap();
    store.save_connection(&connection("b"), &just(&word())).unwrap();
    assert_eq!(ssh_secrets(&store, "a").unwrap(), some(["", "the-private-key", "open-it"]));
    assert_eq!(password(&store, "a").unwrap().as_deref(), Some("db"));
    assert!(contains(dir.path(), "bastion"), "the scan must see stored data");
    assert!(!contains(dir.path(), "the-private-key") && !contains(dir.path(), "open-it"));

    saved.has_password = true;
    let ssh = saved.ssh.as_mut().unwrap();
    (ssh.has_private_key, ssh.has_passphrase) = (true, true);
    let list = store.list_connections().unwrap();
    assert_eq!(list[0], saved);
    assert_eq!(list[1].ssh, None);
    let json = serde_json::to_value(&list).unwrap();
    assert_eq!(json[1]["ssh"], serde_json::Value::Null);
    assert_eq!(
        json[0]["ssh"],
        serde_json::json!({
            "host": "bastion", "port": 22, "user": "ana", "login": "key", "hasPassword": false,
            "hasPrivateKey": true, "hasPassphrase": true, "approved": {
                "kind": "ED25519",
                "fingerprint": "SHA256:gpKMtHtloNvXkoRe/gRs8MpoPIkVz98u4Pv4R6awwx8",
            },
            "through": null,
        })
    );

    // Without it, nothing about it stays.
    store.save_connection(&connection("a"), &Secrets::default()).unwrap();
    assert_eq!(store.list_connections().unwrap()[0].ssh, None);
    assert_eq!(count(store, dir.path(), "ssh_servers"), 0);
}

/// How many rows a table has. Only one program can use the file, so the store has to go.
fn count(store: Store, dir: &Path, table: &str) -> i64 {
    drop(store);
    let db = rusqlite::Connection::open(dir.join("rustgres.db")).unwrap();
    db.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| row.get(0)).unwrap()
}

#[test]
fn secrets_of_the_ssh_server_are_kept_replaced_and_removed() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path(), KEY).unwrap();
    let nothing = Secrets::default();
    let save = |login: SshLogin, secrets: &Secrets| {
        store.save_connection(&tunnelled("a", login), secrets).unwrap();
        ssh_secrets(&store, "a").unwrap()
    };
    let only = |passphrase: &str| {
        let ssh = SshSecrets { passphrase: Some(passphrase.into()), ..SshSecrets::default() };
        Secrets { ssh: vec![ssh], ..Secrets::default() }
    };
    assert_eq!(save(SshLogin::Key, &key("k", Some("p"))), some(["", "k", "p"]));
    assert_eq!(save(SshLogin::Key, &nothing), some(["", "k", "p"]));
    assert_eq!(save(SshLogin::Key, &only("q")), some(["", "k", "q"]));
    assert_eq!(save(SshLogin::Key, &only("")), some(["", "k", ""]));
    assert_eq!(save(SshLogin::Key, &key("k", Some("p"))), some(["", "k", "p"]));
    // The passphrase belongs to the key before this one.
    assert_eq!(save(SshLogin::Key, &key("l", None)), some(["", "l", ""]));

    // Only what the chosen way to log in needs is saved, whatever comes with it.
    let mut all = key("k", Some("p"));
    all.ssh[0].password = Some("w".into());
    assert_eq!(save(SshLogin::Password, &all), some(["w", "", ""]));
    assert_eq!(has(&store.list_connections().unwrap()[0]), [true, false, false]);
    assert_eq!(save(SshLogin::Password, &nothing), some(["w", "", ""]));
    assert_eq!(save(SshLogin::Key, &all), some(["", "k", "p"]));
    assert_eq!(save(SshLogin::Password, &nothing), some(["", "", ""]));
}

/// Whoever calls the store has to ask for them again. It must not keep them if that is forgotten.
#[test]
fn secrets_of_the_ssh_server_do_not_move_with_it() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path(), KEY).unwrap();
    let moves: [fn(&mut SavedSsh); 3] =
        [|ssh| ssh.host = "other".into(), |ssh| ssh.port = 23, |ssh| ssh.user = "eva".into()];
    for change in moves {
        store.save_connection(&tunnelled("a", SshLogin::Key), &key("k", Some("p"))).unwrap();
        let mut moved = tunnelled("a", SshLogin::Key);
        change(moved.ssh.as_mut().unwrap());
        store.save_connection(&moved, &Secrets::default()).unwrap();
        assert_eq!(ssh_secrets(&store, "a").unwrap(), some(["", "", ""]));
        assert_eq!(has(&store.list_connections().unwrap()[0]), [false; 3]);
    }
}

#[test]
fn a_secret_of_an_ssh_server_is_bound_to_its_place() {
    // Each of these moves a ciphertext to where it was not made for.
    let connection = "UPDATE ssh_servers SET private_key =
        (SELECT private_key FROM ssh_servers WHERE connection_id = 'b') WHERE connection_id = 'a'";
    let kind = "UPDATE ssh_servers SET private_key = passphrase";
    let database = "UPDATE ssh_servers SET private_key =
        (SELECT password FROM connections WHERE id = 'a') WHERE connection_id = 'a'";
    let host = "UPDATE ssh_servers SET host = 'other'";
    let port = "UPDATE ssh_servers SET port = 23";
    let user = "UPDATE ssh_servers SET user = 'eva'";
    for change in [connection, kind, database, host, port, user] {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path(), KEY).unwrap();
        for id in ["a", "b"] {
            let secrets = Secrets { password: Some("db".into()), ..key("k", Some("p")) };
            store.save_connection(&tunnelled(id, SshLogin::Key), &secrets).unwrap();
        }
        assert_eq!(ssh_secrets(&store, "a").unwrap(), some(["", "k", "p"]));
        drop(store);
        let db = rusqlite::Connection::open(dir.path().join("rustgres.db")).unwrap();
        assert!(db.execute(change, []).unwrap() > 0);
        drop(db);
        let store = Store::open(dir.path(), KEY).unwrap();
        assert!(matches!(ssh_secrets(&store, "a"), Err(StoreError::WrongKey)), "{change}");
        assert_eq!(password(&store, "a").unwrap().as_deref(), Some("db"));
    }
}

/// The way along these hosts, the first one that is called first.
fn along(hosts: &[&str]) -> SavedConnection {
    let server = |host: &&str| {
        let ssh = tunnelled("a", SshLogin::Key).ssh.unwrap();
        SavedSsh { host: (*host).into(), ..ssh }
    };
    let join = |before, server| SavedSsh { through: Some(Box::new(before)), ..server };
    SavedConnection { ssh: hosts.iter().map(server).reduce(join), ..connection("a") }
}

/// A private key for each server on this way, which says whose it is.
fn keys(hosts: &[&str]) -> Secrets {
    let one = |host: &&str| key(&format!("key-of-{host}"), Some(host)).ssh.remove(0);
    Secrets { password: Some("db".into()), ssh: hosts.iter().rev().map(one).collect() }
}

/// The private keys that would be used now, in the order in which the servers are called.
fn used(store: &Store) -> Result<Vec<Option<String>>, StoreError> {
    let stored = store.connection("a")?.expect("it is not saved");
    let servers = stored.settings.ssh.iter().flat_map(SavedSsh::back);
    let keys = servers.map(|server| {
        let (key, passphrase) = (stored.private_key(server)?, stored.passphrase(server)?);
        assert_eq!(key.is_some(), passphrase.is_some());
        Ok(key.map(|key| key.expose().clone()))
    });
    let mut keys = keys.collect::<Result<Vec<_>, StoreError>>()?;
    keys.reverse();
    Ok(keys)
}

#[test]
fn jump_hosts_round_trip_in_their_order() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path(), KEY).unwrap();
    let way = ["first", "second", "last"];
    let mut saved = along(&way);
    saved.ssh.as_mut().unwrap().through.as_mut().unwrap().user = "eva".into();
    store.save_connection(&saved, &keys(&way)).unwrap();
    let all = way.map(|host| Some(format!("key-of-{host}")));
    assert_eq!(used(&store).unwrap(), all);

    let list = store.list_connections().unwrap();
    let servers: Vec<_> = list[0].ssh.as_ref().unwrap().back().collect();
    let shown =
        servers.iter().map(|ssh| (ssh.host.as_str(), ssh.user.as_str())).collect::<Vec<_>>();
    assert_eq!(shown, [("last", "ana"), ("second", "eva"), ("first", "ana")]);
    assert!(servers.iter().all(|ssh| ssh.has_private_key && ssh.has_passphrase));
    assert!(servers.iter().all(|ssh| ssh.approved.is_some()));
    let json = serde_json::to_value(&list).unwrap();
    assert_eq!(json[0]["ssh"]["through"]["through"]["host"], "first");
    assert!(contains(dir.path(), "second"), "the scan must see stored data");
    assert!(!contains(dir.path(), "key-of-"));

    // Nothing stays of those that are no longer on the way.
    store.save_connection(&along(&way[..1]), &Secrets::default()).unwrap();
    assert_eq!(count(store, dir.path(), "ssh_servers"), 1);
    let store = Store::open(dir.path(), KEY).unwrap();
    store.save_connection(&along(&way), &keys(&way)).unwrap();
    store.delete_connection("a").unwrap();
    assert_eq!(count(store, dir.path(), "ssh_servers"), 0);
}

/// The same address can be another machine when it is reached through another server.
#[test]
fn a_secret_stays_only_while_the_whole_way_to_its_server_does() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path(), KEY).unwrap();
    let way = ["a", "b", "c"];
    // The new way, and how many of its servers keep what was entered for them.
    let ways: [(&[&str], usize); 13] = [
        (&["a", "b", "c"], 3),
        (&["a", "b", "x"], 2),
        (&["a", "b"], 2),
        (&["a", "x", "c"], 1),
        (&["a", "c", "b"], 1),
        (&["a", "c"], 1),
        (&["a"], 1),
        (&["x", "b", "c"], 0),
        (&["b", "a", "c"], 0),
        (&["c", "b", "a"], 0),
        (&["b", "c"], 0),
        (&["b"], 0),
        (&["c"], 0),
    ];
    for (new, kept) in ways {
        store.save_connection(&along(&way), &keys(&way)).unwrap();
        store.save_connection(&along(new), &Secrets::default()).unwrap();
        let expected: Vec<_> =
            (0..new.len()).map(|n| (n < kept).then(|| format!("key-of-{}", way[n]))).collect();
        assert_eq!(used(&store).unwrap(), expected, "{new:?}");
        assert_eq!(password(&store, "a").unwrap().as_deref(), Some("db"));
    }
    let changes: [fn(&mut SavedSsh); 3] =
        [|ssh| ssh.host = "x".into(), |ssh| ssh.port = 23, |ssh| ssh.user = "eva".into()];
    for change in changes {
        for changed in 0..way.len() {
            store.save_connection(&along(&way), &keys(&way)).unwrap();
            let mut new = along(&way);
            let mut server = new.ssh.as_mut().unwrap();
            for _ in changed + 1..way.len() {
                server = server.through.as_mut().unwrap();
            }
            change(server);
            store.save_connection(&new, &Secrets::default()).unwrap();
            let kept = used(&store).unwrap().iter().map(Option::is_some).collect::<Vec<_>>();
            let expected: Vec<_> = (0..way.len()).map(|n| n < changed).collect();
            assert_eq!(kept, expected, "server {changed}");
        }
    }
}

/// As when somebody can write to the file, but does not know the encryption key.
#[test]
fn a_secret_of_a_jump_host_is_bound_to_its_place_on_the_way() {
    let take = |from: u8, to: u8| {
        format!(
            "UPDATE ssh_servers SET private_key =
             (SELECT private_key FROM ssh_servers WHERE position = {from}) WHERE position = {to}"
        )
    };
    let mut changes = vec![
        // The order of the first two.
        "UPDATE ssh_servers SET position = 5 WHERE position = 1;
         UPDATE ssh_servers SET position = 1 WHERE position = 2;
         UPDATE ssh_servers SET position = 2 WHERE position = 5"
            .into(),
        // One less.
        "DELETE FROM ssh_servers WHERE position = 2".into(),
        "UPDATE ssh_servers SET host = 'x' WHERE position = 2".into(),
        "UPDATE ssh_servers SET port = 23 WHERE position = 2".into(),
        "UPDATE ssh_servers SET user = 'eva' WHERE position = 2".into(),
    ];
    for from in 0..3 {
        changes.extend((0..3).filter(|to| *to != from).map(|to| take(from, to)));
    }
    // All at the same address, as seen from the one before, so that only the place tells them apart.
    for (way, changes) in [(["a", "b", "c"], &changes[..]), (["localhost"; 3], &changes[1..])] {
        for change in changes {
            let dir = tempfile::tempdir().unwrap();
            let store = Store::open(dir.path(), KEY).unwrap();
            store.save_connection(&along(&way), &keys(&way)).unwrap();
            assert_eq!(used(&store).unwrap().len(), 3);
            drop(store);
            let db = rusqlite::Connection::open(dir.path().join("rustgres.db")).unwrap();
            db.execute_batch(change).unwrap();
            drop(db);
            let store = Store::open(dir.path(), KEY).unwrap();
            assert!(matches!(used(&store), Err(StoreError::WrongKey)), "{change}");
        }
    }
}

/// Without an approved key, every login ends before it begins.
#[test]
fn an_approved_key_that_cannot_be_read_approves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path(), KEY).unwrap();
    store.save_connection(&tunnelled("a", SshLogin::Key), &key("k", None)).unwrap();
    drop(store);
    let db = rusqlite::Connection::open(dir.path().join("rustgres.db")).unwrap();
    db.execute("UPDATE ssh_servers SET approved_key = 'ssh-dss AAAA'", []).unwrap();
    drop(db);
    let store = Store::open(dir.path(), KEY).unwrap();
    assert_eq!(store.list_connections().unwrap()[0].ssh.as_ref().unwrap().approved, None);
}

/// Otherwise a password could go to a host that it was not entered for.
#[test]
fn settings_and_password_always_belong_together() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path(), KEY).unwrap();
    let pairs = [("one", word()), ("two", word())];
    let save = |(host, secret): &(&str, String)| {
        let moved = SavedConnection { host: (*host).into(), ..connection("a") };
        store.save_connection(&moved, &just(secret)).unwrap();
    };
    save(&pairs[0]);
    std::thread::scope(|threads| {
        let writer = threads.spawn(|| (0..300).for_each(|n| save(&pairs[n % 2])));
        while !writer.is_finished() {
            let stored = store.connection("a").unwrap().unwrap();
            let password = stored.password().unwrap().unwrap();
            let (_, own) = pairs.iter().find(|(host, _)| *host == stored.settings.host).unwrap();
            assert!(password.expose() == own, "the password of the other host");
        }
    });
}

#[test]
fn a_change_sees_what_is_saved_and_can_refuse_it() {
    let secret = word();
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path(), KEY).unwrap();
    store.save_connection(&connection("a"), &just(&secret)).unwrap();
    let rename = |saved: &SavedConnection| {
        assert!(saved.has_password);
        let name = saved.name.clone() + "!";
        Ok::<_, StoreError>((SavedConnection { name, ..saved.clone() }, Secrets::default()))
    };
    let changed = store.change_connection("a", rename).unwrap().unwrap();
    assert_eq!((changed.name.as_str(), changed.has_password), ("name a!", true));
    assert_eq!(store.list_connections().unwrap(), std::slice::from_ref(&changed));

    let refuse = |_: &SavedConnection| Err(StoreError::Other("no".into()));
    assert_eq!(store.change_connection("a", refuse).unwrap_err().to_string(), "no");
    assert_eq!(store.list_connections().unwrap(), [changed]);
    // It may have been deleted meanwhile, and must not come back.
    let changed = store.change_connection("b", |_| -> Result<_, StoreError> { unreachable!() });
    assert_eq!(changed.unwrap(), None);
    assert!(store.connection("b").unwrap().is_none());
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
    let secret = word();
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path(), KEY).unwrap();
    let entry = NewHistory {
        error: Some(format!("syntax error at or near \"{secret}\"").into()),
        ..ran("a", &format!("alter role me password '{secret}'"))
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
    assert!(!contains(dir.path(), &secret));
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
    store.save_connection(&connection("a"), &Secrets::default()).unwrap();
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

/// What the release 0.2.0 made of them.
const VERSION_2: &str = "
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

#[test]
fn data_from_the_second_release_is_upgraded() {
    let dir = tempfile::tempdir().unwrap();
    let old = rusqlite::Connection::open(dir.path().join("rustgres.db")).unwrap();
    old.execute_batch(VERSION_1).unwrap();
    old.execute_batch(VERSION_2).unwrap();
    drop(old);

    for _ in 0..2 {
        let store = Store::open(dir.path(), KEY).unwrap();
        let list = store.list_connections().unwrap();
        assert_eq!((list[0].name.as_str(), &list[0].ssh), ("shop", &None));
        assert_eq!(list[0].default_schema.as_deref(), Some("sales"));
        assert_eq!(password(&store, "a").unwrap().as_deref(), Some("kept"));
        assert_eq!(store.list_tabs().unwrap()[0].revision, 3);
        assert_eq!(store.history(&search("a", "")).unwrap().len(), 5);
        assert_eq!(store.saved_queries().unwrap()[0].name, "Orders");
    }
    let store = Store::open(dir.path(), KEY).unwrap();
    store.save_connection(&tunnelled("a", SshLogin::Key), &key("k", None)).unwrap();
    assert_eq!(ssh_secrets(&store, "a").unwrap(), some(["", "k", ""]));
    assert_eq!(password(&store, "a").unwrap().as_deref(), Some("kept"));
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
fn deleting_a_connection_deletes_its_tabs_history_and_ssh_server() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path(), KEY).unwrap();
    store.save_connection(&tunnelled("a", SshLogin::Key), &key("k", None)).unwrap();
    store.save_connection(&tunnelled("b", SshLogin::Key), &key("k", None)).unwrap();
    store.save_tab(&tab("t", "one", 0)).unwrap();
    store.add_history(&ran("a", "x")).unwrap();
    store.set_setting("diagram.a.public", "{}").unwrap();
    store.set_setting("diagram.ab.public", "{}").unwrap();
    store.delete_connection("a").unwrap();
    assert_eq!(store.list_connections().unwrap().len(), 1);
    assert!(store.list_tabs().unwrap().is_empty());
    assert!(store.history(&search("a", "")).unwrap().is_empty());
    assert_eq!(store.setting("diagram.a.public").unwrap(), None);
    assert!(store.setting("diagram.ab.public").unwrap().is_some());
    assert_eq!(count(store, dir.path(), "ssh_servers"), 1);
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
