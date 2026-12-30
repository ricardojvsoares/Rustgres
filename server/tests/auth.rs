mod common;

use axum::http::StatusCode;
use common::app::{App, PASSWORD, Response};
use rustgres::{
    secret::Secret,
    store::{SavedConnection, Secrets, SslMode, Store, StoreError},
};
use serde_json::json;
use std::{path::Path, time::Duration};

#[tokio::test]
async fn api_requires_login() {
    let app = App::new();
    for path in ["/api/me", "/api/anything"] {
        let r = app.get(path).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{path}");
        assert_eq!(r.json()["error"]["code"], "login_required");
    }
    let r = app.post("/api/login", json!({ "password": "wrong" })).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(r.json()["error"]["code"], "wrong_password");
    assert!(r.header("set-cookie").is_none());
}

#[tokio::test]
async fn login_sets_a_strict_cookie() {
    for secure in [false, true] {
        let app = App::with(|config| config.secure_cookie = secure);
        let r = app.post("/api/login", json!({ "password": PASSWORD })).await;
        assert_eq!(r.status, StatusCode::NO_CONTENT);
        let cookie = r.header("set-cookie").unwrap();
        for part in ["rustgres_session=", "HttpOnly", "SameSite=Strict", "Path=/"] {
            assert!(cookie.contains(part), "{cookie}");
        }
        assert_eq!(cookie.contains("Secure"), secure);
        let device = set_cookies(&r).into_iter().find(|c| c.starts_with("rustgres_device="));
        let device = device.unwrap();
        for part in ["HttpOnly", "SameSite=Strict", "Path=/", "Max-Age=31536000"] {
            assert!(device.contains(part), "{device}");
        }
        assert_eq!(device.contains("Secure"), secure);
        let app = app.with_cookie(&cookie);
        assert_eq!(app.get("/api/me").await.status, StatusCode::OK);
        assert_eq!(app.get("/api/anything").await.status, StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn logout_invalidates_cookie() {
    let app = App::new().login().await;
    assert_eq!(app.post("/api/logout", json!({})).await.status, StatusCode::NO_CONTENT);
    assert_eq!(app.get("/api/me").await.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn cross_origin_changes_are_refused() {
    let app = App::new().login().await;
    let logout = |headers: &'static [(&str, &str)]| {
        app.send("POST", "/api/logout", Some(json!({})), headers)
    };
    for headers in [
        &[("origin", "http://evil.test")][..],
        &[("origin", "null")],
        &[("sec-fetch-site", "cross-site")],
        &[("sec-fetch-site", "same-site")],
        &[("origin", "http://localhost:9999")],
    ] {
        assert_eq!(logout(headers).await.status, StatusCode::FORBIDDEN, "{headers:?}");
    }
    let evil = app.send("GET", "/api/me", None, &[("sec-fetch-site", "cross-site")]).await;
    assert_eq!(evil.status, StatusCode::FORBIDDEN);
    assert_eq!(logout(&[("origin", "http://localhost:8432")]).await.status, StatusCode::NO_CONTENT);
    // The session has ended, so the checks after this one refuse the request.
    // A proxy may change the Host header. The browser's own judgement does not depend on it.
    const PROXIED: &[(&str, &str)] =
        &[("origin", "https://db.example.com"), ("sec-fetch-site", "same-origin")];
    assert_eq!(logout(PROXIED).await.status, StatusCode::UNAUTHORIZED);
    const EVIL: &[(&str, &str)] =
        &[("origin", "http://localhost:8432"), ("sec-fetch-site", "cross-site")];
    assert_eq!(logout(EVIL).await.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn failures_slow_down_logins() {
    let app = App::new();
    let login = |password: &'static str| app.post("/api/login", json!({ "password": password }));
    for _ in 0..5 {
        assert_eq!(login("wrong").await.status, StatusCode::UNAUTHORIZED);
    }
    let r = login(PASSWORD).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(r.header("retry-after").as_deref(), Some("1"));
    tokio::time::sleep(std::time::Duration::from_millis(1050)).await;
    assert_eq!(login(PASSWORD).await.status, StatusCode::NO_CONTENT);
    assert_eq!(login("wrong").await.status, StatusCode::UNAUTHORIZED);
}

fn set_cookies(r: &Response) -> Vec<String> {
    let cookies = r.headers.get_all("set-cookie").iter();
    cookies.map(|value| value.to_str().unwrap().to_owned()).collect()
}

/// What a browser sends back: every cookie it was given.
fn cookies(r: &Response) -> String {
    let cookies = set_cookies(r);
    cookies.iter().map(|c| c.split(';').next().unwrap()).collect::<Vec<_>>().join("; ")
}

fn device_cookie(r: &Response) -> String {
    let cookies = cookies(r);
    cookies.split("; ").find(|c| c.starts_with("rustgres_device=")).unwrap().to_owned()
}

/// Logs in with these cookies. Without any, the browser is a stranger.
async fn login(app: &App, password: &str, cookies: &str) -> Response {
    let body = json!({ "password": password });
    app.send("POST", "/api/login", Some(body), &[("cookie", cookies)]).await
}

/// Logs in and returns only the cookie that makes the browser known.
async fn device(app: &App, cookie: &str) -> String {
    device_cookie(&login(app, PASSWORD, cookie).await.ok())
}

async fn fail(app: &App, cookies: &str, times: usize) {
    for _ in 0..times {
        assert_eq!(login(app, "wrong", cookies).await.status, StatusCode::UNAUTHORIZED);
    }
}

async fn assert_blocked(app: &App, cookies: &str) {
    let r = login(app, PASSWORD, cookies).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(r.json()["error"]["code"], "too_many_attempts");
    assert_eq!(r.header("retry-after").as_deref(), Some("1"));
    assert!(set_cookies(&r).is_empty());
}

fn app_in(dir: &Path, key: Option<[u8; 32]>, password: &str) -> App {
    App::with(|config| {
        config.data_dir = dir.into();
        config.key = key.map(Secret::new);
        config.password = password.into();
    })
}

#[tokio::test]
async fn strangers_cannot_lock_out_a_known_browser() {
    let app = App::new();
    let known = cookies(&login(&app, PASSWORD, "").await.ok());
    fail(&app, "", 5).await;
    assert_blocked(&app, "").await;
    assert_eq!(login(&app, PASSWORD, &known).await.status, StatusCode::NO_CONTENT);
    // That login says nothing about the strangers.
    assert_blocked(&app, "").await;
}

#[tokio::test]
async fn a_known_browser_has_the_same_limits() {
    let app = App::new();
    let [known, other] = [device(&app, "").await, device(&app, "").await];
    fail(&app, &known, 5).await;
    assert_blocked(&app, &known).await;
    for cookie in ["", &other] {
        assert_eq!(login(&app, PASSWORD, cookie).await.status, StatusCode::NO_CONTENT);
    }
    assert_blocked(&app, &known).await;
    tokio::time::sleep(Duration::from_millis(1050)).await;
    fail(&app, &known, 1).await;
    let r = login(&app, PASSWORD, &known).await;
    assert_eq!(r.header("retry-after").as_deref(), Some("2"));
    tokio::time::sleep(Duration::from_millis(2050)).await;
    assert_eq!(login(&app, PASSWORD, &known).await.status, StatusCode::NO_CONTENT);
    fail(&app, &known, 5).await;
    assert_blocked(&app, &known).await;
}

#[tokio::test]
async fn a_browser_stays_known_after_a_restart() {
    for key in [None, Some([7; 32])] {
        let dir = tempfile::tempdir().unwrap();
        let known = device(&app_in(dir.path(), key, PASSWORD), "").await;
        let app = app_in(dir.path(), key, PASSWORD);
        fail(&app, "", 5).await;
        assert_blocked(&app, "").await;
        assert_eq!(login(&app, PASSWORD, &known).await.status, StatusCode::NO_CONTENT);
    }
}

#[tokio::test]
async fn a_new_key_makes_every_browser_a_stranger_but_a_new_password_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let known = device(&app_in(dir.path(), Some([7; 32]), PASSWORD), "").await;

    let app = app_in(dir.path(), Some([7; 32]), "another password");
    fail(&app, "", 5).await;
    assert_blocked(&app, "").await;
    assert_eq!(login(&app, "another password", &known).await.status, StatusCode::NO_CONTENT);
    drop(app);

    let app = app_in(dir.path(), Some([8; 32]), PASSWORD);
    fail(&app, &known, 5).await;
    assert_blocked(&app, "").await;
}

#[tokio::test]
async fn forged_device_cookies_count_as_strangers() {
    let app = App::new();
    let known = device(&app, "").await;
    let (start, last) = known.split_at(known.len() - 1);
    let changed = format!("{start}{}", if last == "0" { "1" } else { "0" });
    let stranger = login(&app, "wrong", "").await;
    for forged in ["rustgres_device=", "rustgres_device=zz", start, &changed] {
        let r = login(&app, "wrong", forged).await;
        assert_eq!((r.status, &r.body), (stranger.status, &stranger.body), "{forged}");
        assert_eq!(r.headers, stranger.headers, "{forged}");
    }
    for cookie in ["", &changed] {
        assert_blocked(&app, cookie).await;
    }
    assert_eq!(login(&app, PASSWORD, &known).await.status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn logging_in_again_does_not_give_more_attempts() {
    let app = App::new();
    let first = device(&app, "").await;
    let second = device(&app, &first).await;
    fail(&app, &first, 3).await;
    fail(&app, &second, 2).await;
    for cookie in [&first, &second] {
        assert_blocked(&app, cookie).await;
    }
}

#[tokio::test]
async fn logging_out_keeps_the_browser_known() {
    let app = App::new();
    let r = login(&app, PASSWORD, "").await.ok();
    let known = cookies(&r);
    let r = app.send("POST", "/api/logout", Some(json!({})), &[("cookie", &known)]).await.ok();
    let [session] = &set_cookies(&r)[..] else { panic!("one cookie should change") };
    assert!(session.starts_with("rustgres_session=;"), "{session}");
}

#[tokio::test]
async fn a_device_cookie_opens_nothing() {
    let app = App::new();
    let known = device(&app, "").await;
    let as_session = known.replace("rustgres_device", "rustgres_session");
    for cookie in [&known, &as_session] {
        let r = app.send("GET", "/api/me", None, &[("cookie", cookie)]).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    }
    assert_eq!(login(&app, "wrong", &known).await.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn only_some_browsers_are_counted_on_their_own() {
    let app = App::new();
    let mut known = Vec::new();
    for _ in 0..21 {
        known.push(device(&app, "").await);
    }
    let late = known.pop().unwrap();
    for cookie in &known {
        fail(&app, cookie, 1).await;
    }
    // There is no room for another one, and none of the others is forgotten.
    fail(&app, &late, 5).await;
    for cookie in ["", &late] {
        assert_blocked(&app, cookie).await;
    }
    fail(&app, &known[0], 4).await;
    assert_blocked(&app, &known[0]).await;
    // A login makes room.
    assert_eq!(login(&app, PASSWORD, &known[1]).await.status, StatusCode::NO_CONTENT);
    assert_eq!(login(&app, PASSWORD, &late).await.status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn device_cookies_and_saved_passwords_cannot_be_exchanged() {
    let dir = tempfile::tempdir().unwrap();
    let known = device(&app_in(dir.path(), None, PASSWORD), "").await;
    let connection = SavedConnection {
        id: "a".into(),
        name: "a".into(),
        host: "db".into(),
        port: 5432,
        database: "shop".into(),
        user: "me".into(),
        ssl_mode: SslMode::Disable,
        ca_cert: None,
        read_only: false,
        color: None,
        default_schema: None,
        has_password: false,
        ssh: None,
    };
    let store = Store::open(dir.path(), None).unwrap();
    let secrets = Secrets { password: Some("secret".into()), ..Secrets::default() };
    store.save_connection(&connection, &secrets).unwrap();
    drop(store);

    let db = rusqlite::Connection::open(dir.path().join("rustgres.db")).unwrap();
    let saved: String =
        db.query_row("SELECT hex(password) FROM connections", [], |row| row.get(0)).unwrap();
    let value = known.strip_prefix("rustgres_device=").unwrap();
    assert_eq!(db.execute("UPDATE connections SET password = unhex(?1)", [value]).unwrap(), 1);
    drop(db);

    let store = Store::open(dir.path(), None).unwrap();
    let stored = store.connection("a").unwrap().unwrap();
    assert!(matches!(stored.password(), Err(StoreError::WrongKey)));
    drop(store);
    let app = app_in(dir.path(), None, PASSWORD);
    fail(&app, &format!("rustgres_device={saved}"), 5).await;
    assert_blocked(&app, "").await;
}

#[tokio::test]
async fn security_headers_are_always_set() {
    let app = App::new();
    for path in ["/healthz", "/api/me", "/"] {
        let r = app.get(path).await;
        let policy = r.header("content-security-policy").unwrap();
        assert!(policy.contains("default-src 'none'"), "{policy}");
        assert!(policy.contains("frame-ancestors 'none'"));
        assert!(!policy.contains("script-src 'self' 'unsafe"));
        assert!(policy.contains("font-src 'self'; manifest-src 'self'"));
        assert_eq!(r.header("x-content-type-options").as_deref(), Some("nosniff"));
        assert_eq!(r.header("referrer-policy").as_deref(), Some("no-referrer"));
    }
    assert_eq!(app.get("/api/me").await.header("cache-control").as_deref(), Some("no-store"));
}

#[tokio::test]
async fn strangers_cannot_send_large_bodies() {
    let app = App::new();
    let r = app.post("/api/login", json!({ "password": "x".repeat(100_000) })).await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE);
}
