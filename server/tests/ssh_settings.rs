//! The SSH server in the settings of a connection: what is saved, what is asked for again, and what
//! comes back. Nothing here contacts a server.

mod common;

use common::{
    app::{App, Response},
    ssh::{made_file, made_public},
};
use rustgres::{pg::tunnel::key::read, secret::Secret, store::Store};
use serde_json::{Value, json};
use std::path::Path;

const UNREADABLE: &str = "This is not a private key that Rustgres can read.";
const NEEDS_PASSPHRASE: &str = "The private key needs its passphrase.";
const WRONG_PASSPHRASE: &str = "The passphrase does not open the private key.";
const TEST_FIRST: &str = "Test the connection first, and confirm the key of the SSH server.";

/// An app whose data can be looked at.
struct Saved {
    app: App,
    dir: tempfile::TempDir,
}

impl Saved {
    async fn new() -> Saved {
        let dir = tempfile::tempdir().unwrap();
        Saved { app: open(dir.path()).await, dir }
    }

    async fn create(&self, form: &Value) -> Value {
        self.app.post("/api/connections", form.clone()).await.ok().json()
    }

    async fn update(&self, id: &Value, form: &Value) -> Response {
        self.app.put(&format!("/api/connections/{}", id.as_str().unwrap()), form.clone()).await
    }

    async fn list(&self) -> Value {
        self.app.get("/api/connections").await.ok().json()
    }

    /// The saved secrets of the only connection: the database's password, then the SSH password,
    /// the private key and its passphrase. Only one can use the file, so the app starts anew.
    async fn secrets(&mut self) -> [Option<String>; 4] {
        let nowhere = tempfile::tempdir().unwrap();
        self.app = open(nowhere.path()).await;
        let store = Store::open(self.dir.path(), None).unwrap();
        let id = store.list_connections().unwrap()[0].id.clone();
        let stored = store.connection(&id).unwrap().unwrap();
        let secrets =
            [stored.password(), stored.ssh_password(), stored.private_key(), stored.passphrase()];
        let secrets = secrets.map(|secret| secret.unwrap().map(|secret| secret.expose().clone()));
        drop(store);
        self.app = open(self.dir.path()).await;
        secrets
    }
}

async fn open(dir: &Path) -> App {
    let dir = dir.to_owned();
    App::with(|config| {
        config.data_dir = dir;
    })
    .login()
    .await
}

/// A connection behind an SSH server, as the form sends it.
fn form() -> Value {
    json!({
        "name": "shop", "host": "db", "port": 5432, "database": "shop", "user": "me",
        "password": "db-secret", "sslMode": "prefer", "caCert": null, "readOnly": false,
        "color": null, "defaultSchema": null,
        "ssh": {
            "host": "bastion", "port": 22, "user": "ana", "login": "key",
            "privateKey": made_file(1, Some("open-it")), "passphrase": "open-it", "password": null,
            "approvedKey": made_public(9),
        },
    })
}

/// The same with a password for the SSH server.
fn with_password() -> Value {
    let mut form = form();
    form["ssh"]["login"] = json!("password");
    form["ssh"]["password"] = json!("ssh-secret");
    form["ssh"]["privateKey"] = json!(null);
    form["ssh"]["passphrase"] = json!(null);
    form
}

/// The same without any secret, which keeps the saved ones.
fn unchanged(mut form: Value) -> Value {
    form["password"] = json!(null);
    for field in ["password", "privateKey", "passphrase", "approvedKey"] {
        form["ssh"][field] = json!(null);
    }
    form
}

fn some(texts: [&str; 4]) -> [Option<String>; 4] {
    texts.map(|text| (!text.is_empty()).then(|| text.into()))
}

/// The message of a refused request. Nothing in the answer may be a secret.
#[track_caller]
fn refused(answer: &Response) -> String {
    let text = String::from_utf8_lossy(&answer.body);
    // The page tests the connection when it gets the second one.
    let code = if text.contains(TEST_FIRST) { "test_first" } else { "invalid" };
    assert_eq!((answer.status.as_u16(), &answer.json()["error"]["code"]), (400, &json!(code)));
    for secret in ["db-secret", "ssh-secret", "open-it", "PRIVATE KEY"] {
        assert!(!text.contains(secret), "the answer has a secret");
    }
    answer.json()["error"]["message"].as_str().unwrap().into()
}

#[tokio::test]
async fn an_ssh_server_is_saved_and_its_secrets_do_not_come_back() {
    let mut saved = Saved::new().await;
    let answer = saved.create(&form()).await;
    let expected = json!({
        "host": "bastion", "port": 22, "user": "ana", "login": "key", "hasPassword": false,
        "hasPrivateKey": true, "hasPassphrase": true,
        "approved": answer["ssh"]["approved"],
    });
    assert_eq!(answer["ssh"], expected);
    assert_eq!(answer["ssh"]["approved"]["kind"], "ED25519");
    let fingerprint = answer["ssh"]["approved"]["fingerprint"].as_str().unwrap();
    assert!(fingerprint.starts_with("SHA256:"), "{fingerprint}");
    assert_eq!(saved.list().await, json!([answer]));
    for text in [answer.to_string(), saved.list().await.to_string()] {
        for secret in ["db-secret", "open-it", "PRIVATE KEY", "\"privateKey\"", "\"password\":\""] {
            assert!(!text.contains(secret), "the answer has a secret");
        }
    }
    let key = made_file(1, Some("open-it"));
    assert_eq!(saved.secrets().await, some(["db-secret", "", &key, "open-it"]));

    let answer = saved.update(&answer["id"], &with_password()).await.ok().json();
    let flags = ["hasPassword", "hasPrivateKey", "hasPassphrase"].map(|flag| &answer["ssh"][flag]);
    assert_eq!(flags, [&json!(true), &json!(false), &json!(false)]);
    assert_eq!(saved.secrets().await, some(["db-secret", "ssh-secret", "", ""]));
}

/// Today's form does not know the field, and sends back what it was given.
#[tokio::test]
async fn a_connection_that_is_sent_back_as_it_came_stays_as_it_is() {
    let key = made_file(1, Some("open-it"));
    for (form, secrets) in [
        (form(), ["db-secret", "", &key, "open-it"]),
        (with_password(), ["db-secret", "ssh-secret", "", ""]),
    ] {
        let mut saved = Saved::new().await;
        let before = saved.create(&form).await;
        let mut back = before.clone();
        back["password"] = json!(null);
        assert_eq!(saved.update(&before["id"], &back).await.ok().json(), before);
        assert_eq!(saved.list().await, json!([before]));
        assert_eq!(saved.secrets().await, some(secrets));
    }
}

/// A page from before the upgrade may still be open.
#[tokio::test]
async fn without_the_field_the_tunnel_stays() {
    let mut saved = Saved::new().await;
    let before = saved.create(&form()).await;
    let mut old = unchanged(form());
    old.as_object_mut().unwrap().remove("ssh");
    old["name"] = json!("renamed");
    let after = saved.update(&before["id"], &old).await.ok().json();
    assert_eq!((&after["name"], &after["ssh"]), (&json!("renamed"), &before["ssh"]));
    let key = made_file(1, Some("open-it"));
    assert_eq!(saved.secrets().await, some(["db-secret", "", &key, "open-it"]));

    // Such a page can still not send the password elsewhere.
    old["host"] = json!("other");
    let message = "Enter the password again. The saved one is only for the previous host and port.";
    assert_eq!(refused(&saved.update(&before["id"], &old).await), message);

    // A new connection without the field has none.
    old["password"] = json!("");
    assert_eq!(saved.create(&old).await["ssh"], json!(null));
}

#[tokio::test]
async fn a_tunnel_is_removed_and_added_only_with_the_password() {
    let mut saved = Saved::new().await;
    let id = saved.create(&form()).await["id"].clone();
    let message = "Enter the password again. The saved one is only for the previous way to the \
                   database.";
    let mut direct = unchanged(form());
    direct["ssh"] = json!(null);
    let answer = saved.update(&id, &direct).await;
    assert_eq!(refused(&answer), message);
    assert_eq!(answer.json()["enterAgain"], json!(["password"]));
    assert_eq!(saved.list().await[0]["ssh"]["host"], "bastion");
    direct["password"] = json!("again");
    assert_eq!(saved.update(&id, &direct).await.ok().json()["ssh"], json!(null));
    assert_eq!(saved.secrets().await, some(["again", "", "", ""]));

    let mut back = form();
    back["password"] = json!(null);
    assert_eq!(refused(&saved.update(&id, &back).await), message);
    saved.update(&id, &form()).await.ok();
}

#[tokio::test]
async fn another_ssh_server_gets_no_saved_secret() {
    let mut saved = Saved::new().await;
    for (before, secret) in
        [(form(), ("privateKey", made_file(1, None))), (with_password(), ("password", "x".into()))]
    {
        let id = saved.create(&before).await["id"].clone();
        for (field, value) in
            [("host", json!("other")), ("port", json!(23)), ("user", json!("eva"))]
        {
            let mut moved = unchanged(before.clone());
            moved["ssh"][field] = value;
            // As if it had been confirmed for the new address.
            moved["ssh"]["approvedKey"] = json!(made_public(8));
            let answer = saved.update(&id, &moved).await;
            let message = "Enter the secrets of the SSH server and the password again. The saved \
                           ones are only for the previous SSH server.";
            assert_eq!(refused(&answer), message);
            assert_eq!(answer.json()["enterAgain"], json!(["password", "ssh"]));

            // A new passphrase does not bring the saved key along.
            moved["password"] = json!("again");
            moved["ssh"]["passphrase"] = json!("open-it");
            assert_eq!(saved.update(&id, &moved).await.json()["enterAgain"], json!(["ssh"]));
            assert_eq!(saved.list().await[0]["ssh"][field], before["ssh"][field]);
        }
        let mut moved = unchanged(before.clone());
        moved["password"] = json!("again");
        moved["ssh"]["host"] = json!("other");
        moved["ssh"]["approvedKey"] = json!(made_public(8));
        moved["ssh"][secret.0] = json!(secret.1);
        let answer = saved.update(&id, &moved).await.ok().json();
        assert_eq!(answer["ssh"]["host"], "other");
        let (password, key) = match secret.0 {
            "password" => (secret.1.as_str(), ""),
            _ => ("", secret.1.as_str()),
        };
        assert_eq!(saved.secrets().await, some(["again", password, key, ""]));
        saved.app.delete(&format!("/api/connections/{}", id.as_str().unwrap())).await.ok();
    }
}

/// Every combination of what is saved and what is sent.
#[tokio::test]
async fn a_key_and_its_passphrase_are_replaced_together() {
    let (plain, locked) = (made_file(1, None), made_file(1, Some("open-it")));
    let (other, other_locked) = (made_file(2, None), made_file(2, Some("two")));
    let mut saved = Saved::new().await;
    let id = saved.create(&form()).await["id"].clone();
    // What is saved before, what is sent, and the message or what is saved then. "-" is null.
    let (l, p, o, ol) = (&*locked, &*plain, &*other, &*other_locked);
    let cases = [
        ((l, "open-it"), ("-", "-"), Ok((l, "open-it"))),
        ((l, "open-it"), ("-", "open-it"), Ok((l, "open-it"))),
        ((l, "open-it"), ("-", "wrong"), Err(WRONG_PASSPHRASE)),
        ((l, "open-it"), ("-", ""), Err(NEEDS_PASSPHRASE)),
        ((l, "open-it"), (o, "-"), Ok((o, ""))),
        ((l, "open-it"), (o, ""), Ok((o, ""))),
        ((l, "open-it"), (ol, "-"), Err(NEEDS_PASSPHRASE)),
        ((l, "open-it"), (ol, "open-it"), Err(WRONG_PASSPHRASE)),
        ((l, "open-it"), (ol, "two"), Ok((ol, "two"))),
        ((l, "open-it"), ("", "-"), Err("Enter the private key.")),
        ((l, "open-it"), ("nonsense", "-"), Err(UNREADABLE)),
        ((p, ""), ("-", "-"), Ok((p, ""))),
        // A key without one ignores it, and it may be the one for a key that comes later.
        ((p, ""), ("-", "any"), Ok((p, "any"))),
        ((p, "any"), ("-", ""), Ok((p, ""))),
        ((p, ""), (l, "-"), Err(NEEDS_PASSPHRASE)),
        ((p, ""), (l, "open-it"), Ok((l, "open-it"))),
    ];
    let sent = |(key, passphrase): (&str, &str)| {
        let value = |text: &str| if text == "-" { json!(null) } else { json!(text) };
        let mut sent = unchanged(form());
        sent["ssh"]["privateKey"] = value(key);
        sent["ssh"]["passphrase"] = value(passphrase);
        sent
    };
    for (i, (before, change, expected)) in cases.into_iter().enumerate() {
        saved.update(&id, &sent(before)).await.ok();
        let answer = saved.update(&id, &sent(change)).await;
        let after = match expected {
            Ok(after) => {
                assert_eq!(answer.ok().json()["ssh"]["hasPassphrase"], !after.1.is_empty(), "{i}");
                after
            }
            Err(message) => {
                assert_eq!(refused(&answer), message, "{i}");
                before
            }
        };
        assert_eq!(saved.secrets().await, some(["db-secret", "", after.0, after.1]), "{i}");
    }
}

#[tokio::test]
async fn an_incomplete_ssh_server_is_not_saved() {
    let saved = Saved::new().await;
    let cases = [
        ("host", json!(" "), "Enter the host of the SSH server."),
        ("user", json!(""), "Enter the user of the SSH server."),
        ("port", json!(0), "Enter a port of the SSH server from 1 to 65535."),
        ("privateKey", json!(null), "Enter the private key."),
        ("privateKey", json!(""), "Enter the private key."),
        ("privateKey", json!("nonsense"), UNREADABLE),
        ("passphrase", json!(null), NEEDS_PASSPHRASE),
        ("passphrase", json!("wrong"), WRONG_PASSPHRASE),
        ("approvedKey", json!(null), TEST_FIRST),
        (
            "approvedKey",
            json!("ssh-dss AAAA"),
            "This is not the key of an SSH server that Rustgres can read.",
        ),
    ];
    for (field, value, message) in cases {
        let mut form = form();
        form["ssh"][field] = value;
        assert_eq!(refused(&saved.app.post("/api/connections", form).await), message);
    }
    for password in [json!(null), json!("")] {
        let mut form = with_password();
        form["ssh"]["password"] = password;
        let answer = saved.app.post("/api/connections", form).await;
        assert_eq!(refused(&answer), "Enter the password of the SSH server.");
    }
    assert_eq!(saved.list().await, json!([]));

    // Nothing is saved for the other way to log in.
    let id = saved.create(&form()).await["id"].clone();
    let mut other = unchanged(form());
    other["ssh"]["login"] = json!("password");
    assert_eq!(refused(&saved.update(&id, &other).await), "Enter the password of the SSH server.");
}

#[tokio::test]
async fn an_approved_key_is_only_for_its_address() {
    let saved = Saved::new().await;
    let id = saved.create(&form()).await["id"].clone();
    let approved = async || saved.list().await[0]["ssh"]["approved"]["fingerprint"].clone();
    let first = approved().await;

    // It says who the server is, not who logs in.
    let mut moved = form();
    moved["ssh"]["approvedKey"] = json!(null);
    moved["ssh"]["user"] = json!("eva");
    saved.update(&id, &moved).await.ok();
    assert_eq!(approved().await, first);
    for (field, value) in [("host", json!("other")), ("port", json!(23))] {
        let mut moved = moved.clone();
        moved["ssh"][field] = value;
        assert_eq!(refused(&saved.update(&id, &moved).await), TEST_FIRST);
    }

    // Another key at the same address asks for nothing, because the user has just confirmed it.
    moved = unchanged(moved);
    moved["ssh"]["approvedKey"] = json!(format!("{} root@bastion", made_public(8)));
    saved.update(&id, &moved).await.ok();
    assert_ne!(approved().await, first);
}

/// Each keeps something that the other replaces.
#[tokio::test]
async fn two_changes_at_once_do_not_mix_two_ssh_servers() {
    let mut saved = Saved::new().await;
    for _ in 0..20 {
        let id = saved.create(&form()).await["id"].clone();
        let mut moved = with_password();
        moved["ssh"]["host"] = json!("other");
        moved["ssh"]["login"] = json!("key");
        moved["ssh"]["privateKey"] = json!(made_file(2, None));
        let mut kept = unchanged(form());
        kept["ssh"]["passphrase"] = json!("open-it");
        let (first, second) = tokio::join!(saved.update(&id, &moved), saved.update(&id, &kept));
        assert_eq!(first.status, 200);
        assert!([200, 400].contains(&second.status.as_u16()), "{}", second.status);
        assert_eq!(saved.list().await[0]["ssh"]["host"], "other");
        let other = made_file(2, None);
        assert_eq!(saved.secrets().await, some(["db-secret", "", &other, ""]));
        saved.app.delete(&format!("/api/connections/{}", id.as_str().unwrap())).await.ok();
    }
}

/// One brings another key, and the other a passphrase for the saved one.
#[tokio::test]
async fn two_changes_at_once_do_not_mix_a_key_and_a_passphrase() {
    let mut saved = Saved::new().await;
    let id = saved.create(&form()).await["id"].clone();
    for _ in 0..30 {
        saved.update(&id, &form()).await.ok();
        let (mut key, mut passphrase) = (unchanged(form()), unchanged(form()));
        key["ssh"]["privateKey"] = json!(made_file(2, Some("two")));
        key["ssh"]["passphrase"] = json!("two");
        passphrase["ssh"]["passphrase"] = json!("open-it");
        let (first, _) = tokio::join!(saved.update(&id, &key), saved.update(&id, &passphrase));
        first.ok();
        let [_, _, key, passphrase] = saved.secrets().await;
        let (key, passphrase) = (Secret::from(key.unwrap()), passphrase.map(Secret::from));
        assert!(read(&key, passphrase.as_ref()).is_ok(), "they do not belong together");
    }
}

#[tokio::test]
async fn an_address_and_the_fixed_connection_have_no_ssh_server() {
    let url = "postgres://u:p@h/d".to_owned();
    let app = App::with(|config| config.database_url = Some(url.clone().into())).login().await;
    assert_eq!(app.get("/api/connections").await.json()[0]["ssh"], json!(null));
    let parsed = app.post("/api/connections/parse-url", json!({ "url": url })).await.ok().json();
    // Without the field, the form keeps what it has.
    assert!(parsed.get("ssh").is_none(), "{parsed}");
}
