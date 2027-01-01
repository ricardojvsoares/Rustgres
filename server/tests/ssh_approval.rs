//! Who an SSH server is: how the user learns its key, confirms it, and hears that it has changed.
//! And what the server hears meanwhile.

mod common;

use common::{
    app::{App, Response, form},
    both,
    ssh::{HostKey, Odd, Running, file, made_file, made_public, public_key},
};
use russh::MethodKind;
use rustgres::pg::tunnel::host_key;
use serde_json::{Value, json};

const TEST: &str = "/api/connections/test";

/// An SSH server that takes a password, and says which key it has.
async fn server() -> Running {
    Odd { methods: vec![MethodKind::Password], ..Odd::default() }.start().await
}

/// A connection behind this server, whose key nobody has confirmed. Nothing answers at the
/// database's address, so that no database is needed.
fn behind(server: &Running) -> Value {
    json!({
        "name": "shop", "host": "127.0.0.1", "port": 1, "database": "shop", "user": "me",
        "password": "db-secret", "sslMode": "disable", "caCert": null, "readOnly": false,
        "color": null, "defaultSchema": null,
        "ssh": {
            "host": "127.0.0.1", "port": server.port, "user": "ana", "login": "password",
            "password": "ssh-secret", "approvedKey": null,
        },
    })
}

fn with(form: &Value, field: &str, value: Value) -> Value {
    let mut form = form.clone();
    form["ssh"][field] = value;
    form
}

/// Without secrets, as when a saved connection is tested or changed.
fn of_saved(form: &Value, id: &Value) -> Value {
    let mut form = with(form, "password", json!(null));
    (form["id"], form["password"]) = (id.clone(), json!(null));
    form
}

fn shown(number: u8) -> Value {
    serde_json::to_value(host_key::show(&host_key::read(&made_public(number)).unwrap())).unwrap()
}

/// The question about a key. Its text is all that the form of today can show.
#[track_caller]
fn assert_asked(answer: &Response, port: u16, key: u8, previous: Option<u8>) {
    assert_asked_about(answer, None, port, key, previous);
}

/// The same about a jump host, or about the server behind one.
#[track_caller]
fn assert_asked_about(
    answer: &Response,
    jump: Option<usize>,
    port: u16,
    key: u8,
    previous: Option<u8>,
) {
    let (code, how) = match previous {
        Some(_) => ("ssh_key_changed", "has changed"),
        None => ("ssh_key_unknown", "is not approved"),
    };
    let mut message = format!("The key of 127.0.0.1:{port} {how}. No login was sent.");
    if let Some(number) = jump {
        message = format!("Jump host {number}: {message}");
    }
    // Those before it got their logins.
    let got = answer.json()["error"]["message"].as_str().unwrap().replace(" to it.", ".");
    assert_eq!(got, message);
    let message = &answer.json()["error"]["message"];
    let shown_key = shown(key);
    let expected = json!({
        "error": { "code": code, "message": message, "pg": null },
        "sshKey": {
            "host": "127.0.0.1", "port": port, "kind": shown_key["kind"],
            "fingerprint": shown_key["fingerprint"], "key": made_public(key),
            "previous": previous.map(shown), "jump": jump,
        },
    });
    assert_eq!((answer.status.as_u16(), answer.json()), (409, expected));
}

/// The login worked, and only the database was not there.
#[track_caller]
fn assert_let_in(answer: &Response) {
    let message = "The SSH server could not reach 127.0.0.1:1: the name is wrong, or nothing \
                   answers there.";
    assert_eq!(
        (answer.status.as_u16(), &answer.json()["error"]["message"]),
        (422, &json!(message))
    );
}

const LOGIN: [&str; 4] = ["connected", "user ana", "password ssh-secret", "open 127.0.0.1:1"];

#[tokio::test]
async fn a_key_is_shown_before_anything_is_sent() {
    let app = App::new().login().await;
    let server = server().await;
    let answer = app.post(TEST, behind(&server)).await;
    assert_asked(&answer, server.port, 9, None);
    assert_eq!(server.heard(), ["connected"]);

    // "Trust this key" sends the same again, with the key that was shown.
    let key = answer.json()["sshKey"]["key"].clone();
    let form = with(&behind(&server), "approvedKey", key);
    assert_let_in(&app.post(TEST, form.clone()).await);
    assert_eq!(server.heard()[1..], LOGIN);

    // A test saves nothing, and saving contacts nobody.
    assert_eq!(app.get("/api/connections").await.json(), json!([]));
    let saved = app.post("/api/connections", form).await.ok().json();
    assert_eq!(saved["ssh"]["approved"], shown(9));
    assert_eq!(server.heard().len(), 5);
}

#[tokio::test]
async fn a_key_that_changes_before_it_is_confirmed_is_shown_again() {
    let app = App::new().login().await;
    let mut server = server().await;
    assert_asked(&app.post(TEST, behind(&server)).await, server.port, 9, None);
    server.change_key(HostKey::Made(8));
    let form = with(&behind(&server), "approvedKey", json!(made_public(9)));
    assert_asked(&app.post(TEST, form.clone()).await, server.port, 8, Some(9));
    assert_eq!(server.heard(), ["connected", "connected"]);
    let form = with(&form, "approvedKey", json!(made_public(8)));
    assert_let_in(&app.post(TEST, form).await);
}

#[tokio::test]
async fn a_changed_key_stops_everything_until_it_is_replaced() {
    let app = App::new().login().await;
    let mut server = server().await;
    let approved = with(&behind(&server), "approvedKey", json!(made_public(9)));
    let id = app.post("/api/connections", approved.clone()).await.ok().json()["id"].clone();
    let path = format!("/api/connections/{}", id.as_str().unwrap());
    let run = json!({ "connectionId": id, "script": "select 1" });
    assert_let_in(&app.post("/api/tabs/t/run", run.clone()).await);
    assert_eq!(server.heard(), LOGIN);

    server.change_key(HostKey::Made(8));
    let message = format!("The key of 127.0.0.1:{} has changed. No login was sent.", server.port);
    let tab = app.post("/api/tabs/t/run", run.clone()).await;
    let tree = app.get(&format!("{path}/catalog/schemas")).await;
    for answer in [tab, tree] {
        let error = &answer.json()["error"];
        assert_eq!((answer.status.as_u16(), &error["code"]), (422, &json!("postgres")));
        assert_eq!((&error["pg"]["kind"], &error["message"]), (&json!("sshKey"), &json!(message)));
    }

    // Without the key in the form, the saved one counts.
    let form = of_saved(&behind(&server), &id);
    assert_asked(&app.post(TEST, form.clone()).await, server.port, 8, Some(9));
    assert_eq!(server.heard()[4..], ["connected"; 3]);

    // Replacing it asks for no secret.
    let form = with(&form, "approvedKey", json!(made_public(8)));
    assert_let_in(&app.post(TEST, form.clone()).await);
    assert_eq!(app.get("/api/connections").await.json()[0]["ssh"]["approved"], shown(9));
    assert_eq!(app.put(&path, form).await.ok().json()["ssh"]["approved"], shown(8));
    assert_let_in(&app.post("/api/tabs/t/run", run).await);
}

#[tokio::test]
async fn an_approval_does_not_move_to_another_address() {
    let app = App::new().login().await;
    let (first, second) = (server().await, server().await);
    let approved = with(&behind(&first), "approvedKey", json!(made_public(9)));
    let id = app.post("/api/connections", approved).await.ok().json()["id"].clone();
    let mut moved = behind(&second);
    moved["id"] = id;
    // It has the same key, but nobody has confirmed that for this address.
    assert_asked(&app.post(TEST, moved).await, second.port, 9, None);
    assert_eq!(second.heard(), ["connected"]);
    assert!(first.heard().is_empty());
}

#[tokio::test]
async fn what_is_missing_is_said_before_anybody_is_contacted() {
    let app = App::new().login().await;
    let server = server().await;
    let approved = with(&behind(&server), "approvedKey", json!(made_public(9)));
    let id = app.post("/api/connections", approved.clone()).await.ok().json()["id"].clone();
    let saved = of_saved(&approved, &id);
    let key =
        with(&with(&approved, "login", json!("key")), "privateKey", json!(made_file(1, Some("x"))));
    for (form, status, message) in [
        (with(&approved, "password", json!(null)), 400, "Enter the password of the SSH server."),
        (with(&saved, "login", json!("key")), 400, "Enter the private key."),
        (with(&saved, "user", json!("eva")), 400, "Enter the secrets of the SSH server and the"),
        (key.clone(), 422, "The private key needs its passphrase."),
        (
            with(&key, "passphrase", json!("y")),
            422,
            "The passphrase does not open the private key.",
        ),
    ] {
        let answer = app.post(TEST, form).await;
        let text = answer.json()["error"]["message"].as_str().unwrap().to_owned();
        assert_eq!(answer.status.as_u16(), status, "{text}");
        assert!(text.starts_with(message), "{text}");
    }
    assert!(server.heard().is_empty());

    // What was saved is used where it was entered for.
    assert_let_in(&app.post(TEST, saved).await);
    assert_eq!(server.heard(), LOGIN);
}

/// The saved passphrase belongs to the saved key.
#[tokio::test]
async fn a_new_key_is_tested_without_the_saved_passphrase() {
    let app = App::new().login().await;
    let server = Odd { methods: vec![MethodKind::PublicKey], ..Odd::default() }.start().await;
    let mut form = with(&behind(&server), "approvedKey", json!(made_public(9)));
    form["ssh"]["login"] = json!("key");
    form["ssh"]["privateKey"] = json!(made_file(1, Some("open-it")));
    form["ssh"]["passphrase"] = json!("open-it");
    let id = app.post("/api/connections", form.clone()).await.ok().json()["id"].clone();
    let mut form = with(&of_saved(&form, &id), "passphrase", json!(null));
    form["ssh"]["privateKey"] = json!(made_file(2, Some("open-it")));
    let answer = app.post(TEST, form.clone()).await;
    assert_eq!(answer.json()["error"]["message"], "The private key needs its passphrase.");
    assert!(server.heard().is_empty());
    form["ssh"]["privateKey"] = json!(null);
    assert_let_in(&app.post(TEST, form).await);
}

/// The usual way, from the first test to a statement.
#[tokio::test]
async fn a_connection_is_made_through_an_ssh_server() {
    both(|db| async move {
        let app = App::new().login().await;
        let mut form = form(&db);
        form["ssh"] = json!({
            "host": "ssh", "port": 23, "user": "ana", "login": "password", "password": file("password"),
            "approvedKey": null,
        });
        let asked = app.post(TEST, form.clone()).await;
        assert_eq!(asked.status, 409);
        let key = asked.json()["sshKey"].clone();
        let expected = public_key("host-a-ed25519.pub");
        assert_eq!(key["key"], host_key::write(&expected));
        form["ssh"]["approvedKey"] = key["key"].clone();
        let version = app.post(TEST, form.clone()).await.ok().json()["version"].clone();
        assert!(version.as_str().unwrap().starts_with(&db.version.to_string()), "{version}");
        let id = app.post("/api/connections", form).await.ok().json()["id"].clone();
        let run = json!({ "connectionId": id, "script": "select host(inet_client_addr())" });
        let output = app.post("/api/tabs/t/run", run).await.ok().lines().ok();
        let from = output.rows()[0][0].as_str().unwrap().to_owned();
        let ssh = tokio::net::lookup_host(("ssh", 23)).await.unwrap().next().unwrap();
        assert_eq!(from, ssh.ip().to_string());
    })
    .await;
}

/// Each server is asked about in its turn, and nobody behind it hears anything before that.
#[tokio::test]
async fn the_key_of_every_server_on_the_way_is_confirmed_by_itself() {
    let app = App::new().login().await;
    let odd = |key| Odd {
        key: HostKey::Made(key),
        methods: vec![MethodKind::Password],
        ..Odd::default()
    };
    let servers = [odd(1).start().await, odd(2).start().await, odd(3).start().await];
    let mut form = behind(&servers[2]);
    let hop = |n: usize| behind(&servers[n])["ssh"].clone();
    form["ssh"]["through"] = hop(1);
    form["ssh"]["through"]["through"] = hop(0);
    let paths = ["/ssh/through/through", "/ssh/through", "/ssh"];
    for n in 0..3 {
        let answer = app.post(TEST, form.clone()).await;
        let jump = [Some(1), Some(2), None][n];
        assert_asked_about(&answer, jump, servers[n].port, n as u8 + 1, None);
        assert_eq!(servers[n].heard(), ["connected"]);
        assert!(servers[n + 1..].iter().all(|server| server.heard().is_empty()));
        form.pointer_mut(paths[n]).unwrap()["approvedKey"] = answer.json()["sshKey"]["key"].clone();
    }
    assert_let_in(&app.post(TEST, form.clone()).await);
    let id = app.post("/api/connections", form.clone()).await.ok().json()["id"].clone();
    let run = json!({ "connectionId": id, "script": "select 1" });
    assert_let_in(&app.post("/api/tabs/t/run", run).await);

    // The saved keys count for the saved way, and the previous one is shown for a changed one.
    let mut servers = servers;
    servers[1].change_key(HostKey::Made(5));
    let mut saved = of_saved(&form, &id);
    for path in paths {
        let server = saved.pointer_mut(path).unwrap();
        (server["password"], server["approvedKey"]) = (json!(null), json!(null));
    }
    let answer = app.post(TEST, saved).await;
    assert_asked_about(&answer, Some(2), servers[1].port, 5, Some(2));
}
