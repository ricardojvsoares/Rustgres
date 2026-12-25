use crate::{AppState, config::Config, error::ApiError, secret::Secret, store::Cipher};
use axum::{
    Json,
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::Next,
    response::{AppendHeaders, IntoResponse, Response},
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;

const COOKIE: &str = "rustgres_session";
const LIFETIME: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// Shows that this browser has logged in before. It never logs anybody in.
const DEVICE_COOKIE: &str = "rustgres_device";
const DEVICE_LIFETIME: Duration = Duration::from_secs(365 * 24 * 60 * 60);
/// What device cookies are encrypted for. This can never be the id of a connection. It does not
/// depend on the password, because then a cookie and the key would be enough to try guesses.
const DEVICE_PURPOSE: &str = "device cookie";
/// How many devices can have failures of their own. Each one is another chance to guess.
const MAX_DEVICES: usize = 20;
const FREE_FAILURES: u32 = 5;
const LONGEST_DELAY: u64 = 30;

/// The single user's password, and the browsers logged in with it.
pub struct Auth {
    password: [u8; 32],
    secure_cookie: bool,
    cipher: Cipher,
    state: Mutex<Logins>,
}

#[derive(Default)]
struct Logins {
    /// Hashes of session tokens, with their expiry.
    sessions: HashMap<[u8; 32], Instant>,
    /// Failures of browsers that have never logged in, all together.
    strangers: Failures,
    /// Failures of known browsers since their last login, so that strangers cannot lock them out.
    devices: HashMap<String, Failures>,
}

#[derive(Default)]
struct Failures {
    count: u32,
    blocked_until: Option<Instant>,
}

/// The values of the cookies that a login sets.
struct Tokens {
    session: String,
    device: String,
}

impl Auth {
    pub fn new(config: &Config, cipher: Cipher) -> Auth {
        Auth {
            password: hash(config.password.expose()),
            secure_cookie: config.secure_cookie,
            cipher,
            state: Mutex::default(),
        }
    }

    fn state(&self) -> MutexGuard<'_, Logins> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The id in a device cookie, if this server made it.
    fn device(&self, headers: &HeaderMap) -> Option<String> {
        let encrypted = unhex(cookie(headers, DEVICE_COOKIE)?)?;
        self.cipher.decrypt(DEVICE_PURPOSE, &encrypted).ok()
    }

    /// Checks the password and starts a session.
    fn login(&self, password: &str, headers: &HeaderMap) -> Result<Tokens, Response> {
        let device = self.device(headers);
        let mut state = self.state();
        let state = &mut *state;
        let now = Instant::now();
        // Forgetting a device would give it new free attempts. So when there is no room, further
        // devices are counted with the strangers instead.
        let room = state.devices.len() < MAX_DEVICES;
        let own = device.as_ref().filter(|id| room || state.devices.contains_key(*id));
        let failures = match own {
            Some(id) => state.devices.entry(id.clone()).or_default(),
            None => &mut state.strangers,
        };
        if let Some(wait) =
            failures.blocked_until.and_then(|until| until.checked_duration_since(now))
        {
            let seconds = wait.as_secs_f64().ceil().max(1.0);
            let message = format!("Too many attempts. Try again in {seconds} s.");
            let error = ApiError::new(StatusCode::TOO_MANY_REQUESTS, "too_many_attempts", message);
            return Err(([(header::RETRY_AFTER, seconds.to_string())], error).into_response());
        }
        if !bool::from(hash(password).ct_eq(&self.password)) {
            failures.count = failures.count.saturating_add(1);
            if let Some(extra) = failures.count.checked_sub(FREE_FAILURES) {
                let delay = 1u64.checked_shl(extra).unwrap_or(LONGEST_DELAY).min(LONGEST_DELAY);
                failures.blocked_until = Some(now + Duration::from_secs(delay));
            }
            let message = "That password is not right.";
            return Err(
                ApiError::new(StatusCode::UNAUTHORIZED, "wrong_password", message).into_response()
            );
        }
        match own {
            Some(id) => drop(state.devices.remove(id)),
            None => state.strangers = Failures::default(),
        }
        let session = random::<32>()?;
        // A known browser keeps its id, so that logging in again does not add a counter.
        let device = device.map_or_else(random::<16>, Ok)?;
        let device = self.cipher.encrypt(DEVICE_PURPOSE, &device);
        let device = hex(&device.map_err(|e| ApiError::from(e).into_response())?);
        state.sessions.retain(|_, expiry| *expiry > now);
        state.sessions.insert(hash(&session), now + LIFETIME);
        Ok(Tokens { session, device })
    }

    fn is_logged_in(&self, headers: &HeaderMap) -> bool {
        let Some(token) = cookie(headers, COOKIE) else { return false };
        self.state().sessions.get(&hash(token)).is_some_and(|expiry| *expiry > Instant::now())
    }
}

fn hash(text: &str) -> [u8; 32] {
    Sha256::digest(text).into()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    let pairs = text.as_bytes().chunks(2).map(|pair| str::from_utf8(pair).ok());
    pairs.map(|pair| u8::from_str_radix(pair?, 16).ok()).collect()
}

fn random<const BYTES: usize>() -> Result<String, Response> {
    let mut bytes = [0; BYTES];
    getrandom::fill(&mut bytes).map_err(|e| ApiError::internal(e.to_string()).into_response())?;
    Ok(hex(&bytes))
}

fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|cookies| cookies.split(';'))
        .find_map(|cookie| cookie.trim().strip_prefix(name)?.strip_prefix('='))
}

#[derive(Deserialize)]
pub struct Login {
    password: Secret,
}

pub async fn login(
    State(app): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Login>,
) -> Response {
    let tokens = match app.auth.login(body.password.expose(), &headers) {
        Ok(tokens) => tokens,
        Err(response) => return response,
    };
    let secure = if app.auth.secure_cookie { "; Secure" } else { "" };
    let cookies =
        [(COOKIE, tokens.session, LIFETIME), (DEVICE_COOKIE, tokens.device, DEVICE_LIFETIME)];
    let cookies = cookies.map(|(name, value, lifetime)| {
        let age = lifetime.as_secs();
        let cookie =
            format!("{name}={value}; HttpOnly; SameSite=Strict; Path=/; Max-Age={age}{secure}");
        (header::SET_COOKIE, cookie)
    });
    (StatusCode::NO_CONTENT, AppendHeaders(cookies)).into_response()
}

pub async fn logout(State(app): State<AppState>, headers: HeaderMap) -> Response {
    if let Some(token) = cookie(&headers, COOKIE) {
        app.auth.state().sessions.remove(&hash(token));
    }
    let cookie = format!("{COOKIE}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0");
    (StatusCode::NO_CONTENT, [(header::SET_COOKIE, cookie)]).into_response()
}

pub async fn require_login(State(app): State<AppState>, request: Request, next: Next) -> Response {
    if app.auth.is_logged_in(request.headers()) {
        return next.run(request).await;
    }
    ApiError::new(StatusCode::UNAUTHORIZED, "login_required", "Log in first.").into_response()
}

/// Refuses API requests that another site made the browser send.
pub async fn require_same_origin(request: Request, next: Next) -> Response {
    if !request.uri().path().starts_with("/api/") || is_same_origin(request.headers()) {
        return next.run(request).await;
    }
    let message = "Requests from other sites are not allowed.";
    ApiError::new(StatusCode::FORBIDDEN, "cross_origin", message).into_response()
}

fn is_same_origin(headers: &HeaderMap) -> bool {
    // The browser's own judgement, which pages cannot change. Browsers send it over HTTPS and to
    // localhost. It also holds behind a proxy that changes the Host header.
    if let Some(site) = headers.get("sec-fetch-site") {
        return site == "same-origin" || site == "none";
    }
    let text = |name| headers.get(name).and_then(|value: &HeaderValue| value.to_str().ok());
    if !headers.contains_key(header::ORIGIN) {
        return true;
    }
    let origin = text(header::ORIGIN).and_then(|o| o.split_once("://")).map(|(_, host)| host);
    origin.is_some() && origin == text(header::HOST)
}
