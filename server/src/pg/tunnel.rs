//! Reaches Postgres through an SSH server.

pub mod host_key;
pub mod key;
mod shared;
mod wire;

pub use shared::{Retired, SharedTunnel, Tunnels};

use super::event::{FailKind, PgFail};
use crate::secret::Secret;
use russh::{
    AlgorithmKind, ChannelOpenFailure, ChannelStream, Error, MethodKind, MethodSet, SshId,
    client::{self, AuthResult, Config, Handle, KeyboardInteractiveAuthResponse, Msg},
    kex,
    keys::{
        Algorithm, EcdsaCurve, HashAlg, PrivateKey, PrivateKeyWithHashAlg, PublicKey,
        PublicKeyOrCertificate,
    },
};
use std::{
    borrow::Cow,
    io::ErrorKind,
    iter,
    pin::Pin,
    sync::{
        Arc, Mutex, OnceLock, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll},
    thread,
    time::Duration,
};
use tokio::{
    io::{self, AsyncRead, AsyncWrite, ReadBuf},
    net::{TcpStream, lookup_host},
    sync::{Semaphore, oneshot},
    time::{Instant, sleep, timeout, timeout_at},
};
use wire::{Cut, Socket, wire};

/// For the way from the first contact to the login.
const LOGIN_TIMEOUT: Duration = Duration::from_secs(10);
/// For opening a private key, which comes before that.
const KEY_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a tunnel that nobody uses any more may take to say goodbye.
const GOODBYE: Duration = Duration::from_secs(5);
/// How long the SSH server may be silent before it is asked for a sign of life.
const SILENCE: Duration = Duration::from_secs(15);
/// How much longer that is than for the jump host before it. It counts once for the first question
/// and once for each sign of life that may be missing, so a server is given up eight seconds after
/// the one before it. A dead line is then noticed where it is, and not by those behind it, which
/// hear nothing any more either.
const SILENCE_BEHIND: Duration = Duration::from_secs(2);
/// How many signs of life may be missing.
const MISSING: usize = 3;
/// How often the server has to answer, even if it is not silent.
const CHECK: Duration = Duration::from_secs(60);
/// What a channel receives before its reader takes any of it. A tab that nobody reads costs about
/// twice this much memory. More would make one tab faster on a slow line, and slower on a fast one.
const WINDOW: u32 = 512 * 1024;
/// How many channels may wait for the SSH server's answer at once.
const OPENINGS: usize = 16;
/// Longer than an SSH server tries to reach a database, even if it does nothing else meanwhile. Linux
/// takes 130 seconds.
const NO_ANSWER: Duration = Duration::from_secs(180);

const TOO_OLD: &str = "The SSH server only offers methods that are no longer safe.";

/// Private keys that may be opened at once. Each can take all of the memory in `key.rs`.
static OPEN_KEYS: Semaphore = Semaphore::const_new(2);

const KEY_EXCHANGES: &[kex::Name] = &[
    kex::MLKEM768X25519_SHA256,
    kex::CURVE25519,
    kex::CURVE25519_PRE_RFC_8731,
    kex::ECDH_SHA2_NISTP256,
    kex::ECDH_SHA2_NISTP384,
    kex::ECDH_SHA2_NISTP521,
    kex::DH_GEX_SHA256,
    kex::DH_G16_SHA512,
    kex::DH_G18_SHA512,
    kex::DH_G14_SHA256,
    kex::EXTENSION_SUPPORT_AS_CLIENT,
    kex::EXTENSION_OPENSSH_STRICT_KEX_AS_CLIENT,
];

/// The kinds of keys that a server may have. RSA signs with SHA-2 only.
const KEY_KINDS: [Algorithm; 6] = [
    Algorithm::Ed25519,
    Algorithm::Ecdsa { curve: EcdsaCurve::NistP256 },
    Algorithm::Ecdsa { curve: EcdsaCurve::NistP384 },
    Algorithm::Ecdsa { curve: EcdsaCurve::NistP521 },
    Algorithm::Rsa { hash: Some(HashAlg::Sha512) },
    Algorithm::Rsa { hash: Some(HashAlg::Sha256) },
];

/// How to log in to an SSH server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshServer {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub login: Login,
    /// The key that the user has confirmed. Without one, every login ends before it begins.
    pub approved: Option<PublicKey>,
    /// The jump host before it, which has its own login and key.
    pub through: Option<Box<SshServer>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Login {
    Password(Secret),
    Key { key: Secret, passphrase: Option<Secret> },
}

#[derive(Debug, Clone)]
pub enum TunnelFail {
    /// The server's key is not the approved one. The message is for those who cannot ask the user.
    UnknownKey {
        key: Box<PublicKey>,
        message: String,
        /// The number of the jump host, or `None` for the SSH server itself.
        jump: Option<usize>,
    },
    Failed(PgFail),
}

impl From<PgFail> for TunnelFail {
    fn from(fail: PgFail) -> Self {
        TunnelFail::Failed(fail)
    }
}

impl From<TunnelFail> for PgFail {
    fn from(fail: TunnelFail) -> Self {
        match fail {
            TunnelFail::UnknownKey { message, .. } => PgFail::new(FailKind::SshKey, message),
            TunnelFail::Failed(fail) => fail,
        }
    }
}

fn failed(message: impl Into<String>) -> PgFail {
    PgFail::new(FailKind::Connection, message)
}

/// Says which jump host the message is about. Without a number it is about the SSH server itself, as
/// all of them are when there are no jump hosts.
pub fn about(jump: Option<usize>, message: String) -> String {
    match jump {
        Some(number) => format!("Jump host {number}: {message}"),
        None => message,
    }
}

impl SshServer {
    fn address(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }

    /// This server, then the jump host before it, and so on.
    fn back(&self) -> impl Iterator<Item = &SshServer> {
        iter::successors(Some(self), |server| server.through.as_deref())
    }

    /// The servers in the order in which they are called. This one is the last. Each comes with its
    /// number if it is a jump host.
    pub fn way(&self) -> Vec<(Option<usize>, &SshServer)> {
        let mut way: Vec<_> = self.back().collect();
        way.reverse();
        let jumps = way.len() - 1;
        let number = |n| (n < jumps).then_some(n + 1);
        way.into_iter().enumerate().map(|(n, server)| (number(n), server)).collect()
    }

    /// The kinds of keys to ask for. The approved one only, so that an update of either side, which
    /// may prefer another kind, does not look like a change.
    fn key_kinds(&self) -> Vec<Algorithm> {
        let is_rsa = |kind: &Algorithm| matches!(kind, Algorithm::Rsa { .. });
        let approved = self.approved.as_ref().map(PublicKey::algorithm);
        let wanted = |kind: &Algorithm| match &approved {
            Some(approved) => approved == kind || is_rsa(approved) && is_rsa(kind),
            None => true,
        };
        KEY_KINDS.into_iter().filter(wanted).collect()
    }

    /// Checks who the server is. Nothing about the user has been sent when this returns. Whoever
    /// gives up, here or later, drops the `Cut`, and that closes the connection.
    async fn greet(
        &self,
        stream: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
        key_kinds: Vec<Algorithm>,
    ) -> Result<(Handle<KeyCheck>, Cut), Greeting> {
        let mut config = Config::default();
        config.client_id = SshId::Standard(Cow::Borrowed("SSH-2.0-Rustgres"));
        config.window_size = WINDOW;
        let silence = SILENCE + SILENCE_BEHIND * (self.back().count() as u32 - 1);
        config.keepalive_interval = Some(silence);
        config.keepalive_max = MISSING;
        // No sign of life is asked for while a write is stuck, as in an import on a dead line. This
        // ends it.
        config.inactivity_timeout = Some(silence * (MISSING as u32 + 1));
        config.preferred.kex = Cow::Borrowed(KEY_EXCHANGES);
        config.preferred.key = Cow::Owned(key_kinds);
        let shown = Arc::new(OnceLock::new());
        let check = KeyCheck { approved: self.approved.clone(), shown: shown.clone() };
        let (wire, cut) = wire(stream);
        let greeted = client::connect_stream(Arc::new(config), wire, check).await;
        greeted.map(|handle| (handle, cut)).map_err(|e| match e {
            Error::UnknownKey if let Some(key) = shown.get() => {
                Greeting::UnknownKey(key.clone().into())
            }
            Error::NoCommonAlgo { kind, .. } => Greeting::NothingInCommon(kind),
            _ => Greeting::Ended,
        })
    }
}

/// Why nobody could log in yet.
enum Greeting {
    UnknownKey(Box<PublicKey>),
    NothingInCommon(AlgorithmKind),
    Ended,
}

/// Compares the server's key with the approved one. Everything that a server may ask of its client
/// is refused by default, such as to open a channel.
struct KeyCheck {
    approved: Option<PublicKey>,
    shown: Arc<OnceLock<PublicKey>>,
}

impl client::Handler for KeyCheck {
    type Error = Error;

    async fn check_server_key(&mut self, key: &PublicKeyOrCertificate) -> Result<bool, Error> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = key else { return Ok(false) };
        let _ = self.shown.set(key.clone());
        // The comment of a key means nothing.
        Ok(self.approved.as_ref().is_some_and(|approved| approved.key_data() == key.key_data()))
    }
}

/// An open SSH connection. It closes when the last user is gone.
pub struct Tunnel {
    handle: Arc<Handle<KeyCheck>>,
    /// Tells `watch` to close the connection, and by its end that nobody uses the tunnel any more.
    end: Mutex<Option<oneshot::Sender<()>>>,
    /// For messages, with the number if it is a jump host.
    address: String,
    jump: Option<usize>,
    /// The tunnel to the jump host that this one goes through.
    before: Option<Arc<Tunnel>>,
    openings: Arc<Semaphore>,
    /// The server no longer says what became of a channel.
    is_deaf: AtomicBool,
}

impl Tunnel {
    /// Logs in to each server on the way, from the one before it.
    pub async fn open(server: &SshServer) -> Result<Arc<Tunnel>, TunnelFail> {
        let way = server.way();
        // Before anything is sent, so that a wrong passphrase does not count as a failed login.
        let mut proofs = Vec::new();
        for (jump, server) in &way {
            let named = |fail: PgFail| PgFail { message: about(*jump, fail.message), ..fail };
            proofs.push(Proof::of(&server.login).await.map_err(named)?);
        }
        let mut opened = Opened(None);
        for ((jump, server), proof) in way.into_iter().zip(proofs) {
            let hop = Hop { server, jump, before: opened.0.clone() };
            opened.0 = Some(hop.open(proof).await?);
        }
        opened.0.take().ok_or_else(|| failed("There is no SSH server.").into())
    }

    pub fn is_closed(&self) -> bool {
        self.handle.is_closed() || self.before.as_ref().is_some_and(|before| before.is_closed())
    }

    /// Closes it for everybody who uses it, without a goodbye, and all jump hosts before it.
    fn end(&self) {
        if let Some(end) = self.end.lock().unwrap_or_else(PoisonError::into_inner).take() {
            let _ = end.send(());
        }
        if let Some(before) = &self.before {
            before.end();
        }
    }

    /// Whether new channels may be opened in it.
    pub fn is_usable(&self) -> bool {
        !self.is_closed() && !self.is_deaf.load(Ordering::Relaxed)
    }

    /// Opens a channel to a database, at its address as the SSH server sees it. The caller limits
    /// the time.
    ///
    /// The library cannot take back a request for a channel. If the server agrees after the caller
    /// has given up, somebody has to close that channel. So a task of its own waits for the answer,
    /// and it keeps the tunnel open meanwhile. That cannot add up when a server never answers:
    ///
    /// - Only `OPENINGS` wait at once. Whoever comes later waits for a free place.
    /// - After `NO_ANSWER` the tunnel gets no new channels. Whoever needs one gets a new tunnel, and
    ///   this one closes with the last channel that works.
    pub async fn stream(self: &Arc<Self>, host: &str, port: u16) -> Result<TunnelStream, PgFail> {
        let place = self.openings.clone().acquire_owned().await.map_err(|_| self.lost())?;
        let (tunnel, to) = (self.clone(), host.to_owned());
        let opening = tokio::spawn(async move {
            let _place = place;
            // The server may want to know where the connection comes from. Nobody uses that.
            let opened = tunnel.handle.channel_open_direct_tcpip(to, port.into(), "127.0.0.1", 0);
            let Ok(opened) = timeout(NO_ANSWER, opened).await else {
                tunnel.is_deaf.store(true, Ordering::Relaxed);
                return None;
            };
            Some(
                opened
                    .map(|channel| TunnelStream { inner: channel.into_stream(), _tunnel: tunnel }),
            )
        });
        let refused = match opening.await {
            Ok(Some(Ok(stream))) => return Ok(stream),
            Ok(Some(Err(Error::ChannelOpenFailure(reason)))) => reason,
            _ => return Err(self.lost()),
        };
        let message = match refused {
            ChannelOpenFailure::AdministrativelyProhibited => {
                format!("The SSH server does not allow connections to {host}:{port}.")
            }
            _ => format!(
                "The SSH server could not reach {host}:{port}: the name is wrong, or nothing \
                 answers there."
            ),
        };
        Err(failed(about(self.jump, message)))
    }

    /// Names the tunnel as the reason, if it was lost. Whatever goes through it only sees that
    /// something ended.
    pub fn explain(&self, fail: PgFail) -> PgFail {
        if self.is_closed() && fail.sqlstate.is_none() { self.lost() } else { fail }
    }

    fn lost(&self) -> PgFail {
        match &self.before {
            // It took this one along.
            Some(before) if before.is_closed() => before.lost(),
            _ => {
                let message = format!("The SSH connection to {} was lost.", self.address);
                failed(about(self.jump, message))
            }
        }
    }
}

/// How far a login on several servers has come. Dropped before the end, it closes everything. The
/// tunnels would close by themselves too, but a jump host that never says whether it reached the
/// next server would keep its own open for `NO_ANSWER`.
struct Opened(Option<Arc<Tunnel>>);

impl Drop for Opened {
    fn drop(&mut self) {
        if let Some(tunnel) = &self.0 {
            tunnel.end();
        }
    }
}

/// One server on the way.
struct Hop<'a> {
    server: &'a SshServer,
    jump: Option<usize>,
    /// The tunnel to the jump host before it.
    before: Option<Arc<Tunnel>>,
}

impl Hop<'_> {
    fn failed(&self, message: impl Into<String>) -> PgFail {
        failed(about(self.jump, message.into()))
    }

    async fn open(&self, proof: Proof<'_>) -> Result<Arc<Tunnel>, TunnelFail> {
        let end = Instant::now() + LOGIN_TIMEOUT;
        let work = async {
            let Ok(socket) = timeout_at(end, self.dial()).await else {
                return Err(self.not_reached().into());
            };
            let work = async {
                let (handle, cut) = self.greet(socket?).await?;
                Ok(self.log_in(handle, cut, proof).await?)
            };
            timeout_at(end, work).await.unwrap_or_else(|_| Err(self.silent().into()))
        };
        work.await.map_err(|fail| match (fail, &self.before) {
            // Seen from here, it looks as if this server had failed.
            (TunnelFail::Failed(fail), Some(before)) => before.explain(fail).into(),
            (fail, _) => fail,
        })
    }

    fn silent(&self) -> PgFail {
        self.failed(format!("{} did not answer in 10 seconds.", self.server.address()))
    }

    /// It may also be the jump host that does not answer.
    fn not_reached(&self) -> PgFail {
        let Some(before) = &self.before else { return self.silent() };
        let address = self.server.address();
        let message = format!("The SSH server did not reach {address} in 10 seconds.");
        failed(about(before.jump, message))
    }

    async fn dial(&self) -> Result<Box<dyn Socket>, PgFail> {
        let SshServer { host, port, .. } = self.server;
        if let Some(before) = &self.before {
            return Ok(Box::new(before.stream(host, *port).await?));
        }
        let found = lookup_host((host.as_str(), *port)).await;
        let addresses: Vec<_> = found
            .map_err(|_| self.failed(format!("The SSH server {host} was not found.")))?
            .collect();
        let stream = TcpStream::connect(&*addresses).await.map_err(|e| {
            let kind = match e.kind() {
                ErrorKind::ConnectionRefused => FailKind::Refused,
                _ => FailKind::Connection,
            };
            let message = format!("Nothing answers at {}.", self.server.address());
            PgFail::new(kind, about(self.jump, message))
        })?;
        // Statements are small, and somebody waits for them. If it fails, they are only slower.
        let _ = stream.set_nodelay(true);
        Ok(Box::new(stream))
    }

    async fn greet(&self, socket: Box<dyn Socket>) -> Result<(Handle<KeyCheck>, Cut), TunnelFail> {
        let server = self.server;
        let address = server.address();
        let mut greeted = server.greet(socket, server.key_kinds()).await;
        if server.approved.is_some()
            && let Err(Greeting::NothingInCommon(AlgorithmKind::Key)) = greeted
        {
            // The server no longer has the approved key. Ask which one it has instead.
            greeted = server.greet(self.dial().await?, KEY_KINDS.to_vec()).await;
        }
        greeted.map_err(|e| match e {
            Greeting::UnknownKey(key) => {
                let how = match server.approved {
                    Some(_) => "has changed",
                    None => "is not approved",
                };
                // The jump hosts before it got theirs.
                let whom = if self.before.is_some() { " to it" } else { "" };
                let message = format!("The key of {address} {how}. No login was sent{whom}.");
                TunnelFail::UnknownKey { key, message: about(self.jump, message), jump: self.jump }
            }
            Greeting::NothingInCommon(_) => self.failed(TOO_OLD).into(),
            Greeting::Ended => {
                self.failed(format!("{address} closed the connection. Is it an SSH server?")).into()
            }
        })
    }

    async fn log_in(
        &self,
        mut handle: Handle<KeyCheck>,
        cut: Cut,
        proof: Proof<'_>,
    ) -> Result<Arc<Tunnel>, PgFail> {
        let user = &self.server.user;
        let result = match proof {
            Proof::Password(password) => with_password(&mut handle, user, password).await,
            Proof::Key(key) => with_key(&mut handle, user, key).await,
        };
        // When the connection ends, the library reports a refused login without any methods. A
        // server may also refuse without naming any, and only then does the library end with this.
        let was_refused = match &result {
            Ok(Answer::Refused(methods)) if methods.is_empty() => {
                matches!((&mut handle).await, Err(Error::NoAuthMethod))
            }
            _ => true,
        };
        let (handle, (end, ended)) = (Arc::new(handle), oneshot::channel());
        tokio::spawn(watch(handle.clone(), cut, ended));
        let tunnel = Tunnel {
            handle,
            end: Mutex::new(Some(end)),
            address: self.server.address(),
            jump: self.jump,
            before: self.before.clone(),
            openings: Arc::new(Semaphore::new(OPENINGS)),
            is_deaf: AtomicBool::new(false),
        };
        match result {
            Ok(Answer::Welcome) => Ok(Arc::new(tunnel)),
            Ok(Answer::MoreWanted) => Err(self.failed(
                "The SSH server asks for more than a key or a password. Rustgres does not support \
                 that.",
            )),
            Ok(Answer::OldSignature) => Err(self.failed(TOO_OLD)),
            Ok(Answer::Refused(methods)) if was_refused => {
                Err(self.failed(refusal(user, &methods)))
            }
            Ok(Answer::Refused(_)) | Err(_) => Err(tunnel.lost()),
        }
    }
}

/// Closes the connection when the library cannot. A server that never finishes an exchange of keys
/// gets nothing from us any more. But the library takes it for alive as long as anything arrives, and
/// would wait for ever.
async fn watch(handle: Arc<Handle<KeyCheck>>, mut cut: Cut, ended: oneshot::Receiver<()>) {
    let silent = async move {
        loop {
            sleep(CHECK).await;
            if timeout(NO_ANSWER, handle.send_ping()).await.is_err() {
                break;
            }
        }
    };
    tokio::select! {
        _ = cut.ended() => return,
        _ = silent => return,
        ended = ended => {
            if ended.is_ok() {
                return;
            }
        }
    }
    // Without a handle, the library sends what is left and closes the connection.
    let _ = timeout(GOODBYE, cut.ended()).await;
}

/// Opens a private key, which is slow on purpose for some.
pub async fn read_key(key: Secret, passphrase: Option<Secret>) -> Result<PrivateKey, PgFail> {
    let work = async {
        let place = OPEN_KEYS.acquire().await;
        let (done, result) = oneshot::channel();
        // It goes on when nobody waits any more, and `key.rs` limits for how long. Not a thread of
        // Tokio's, because the program would wait for it when it ends.
        let started = thread::Builder::new().name("private key".into()).spawn(move || {
            let _place = place;
            let _ = done.send(key::read(&key, passphrase.as_ref()));
        });
        started.map_err(|e| failed(format!("Cannot open the private key: {e}")))?;
        result.await.map_err(|_| failed(key::UNREADABLE))?.map_err(failed)
    };
    let late = || failed("Opening the private key took more than 10 seconds.");
    timeout(KEY_TIMEOUT, work).await.unwrap_or_else(|_| Err(late()))
}

/// What is ready to be sent.
enum Proof<'a> {
    Password(&'a Secret),
    Key(Arc<PrivateKey>),
}

impl Proof<'_> {
    async fn of(login: &Login) -> Result<Proof<'_>, PgFail> {
        Ok(match login {
            Login::Password(password) => Proof::Password(password),
            Login::Key { key, passphrase } => {
                Proof::Key(Arc::new(read_key(key.clone(), passphrase.clone()).await?))
            }
        })
    }
}

/// What the server said to a login.
enum Answer {
    Welcome,
    /// It accepts these ways instead.
    Refused(MethodSet),
    /// It asks for a code, or for a second way to log in.
    MoreWanted,
    /// It takes RSA keys only with SHA-1.
    OldSignature,
}

impl From<AuthResult> for Answer {
    fn from(result: AuthResult) -> Self {
        match result {
            AuthResult::Success => Answer::Welcome,
            AuthResult::Failure { partial_success: true, .. } => Answer::MoreWanted,
            AuthResult::Failure { remaining_methods, .. } => Answer::Refused(remaining_methods),
        }
    }
}

fn refusal(user: &str, methods: &MethodSet) -> String {
    let mut accepted = Vec::new();
    for method in methods.iter() {
        let name = match method {
            MethodKind::PublicKey => "key",
            // Most servers ask only for the password this way.
            MethodKind::Password | MethodKind::KeyboardInteractive => "password",
            _ => continue,
        };
        if !accepted.contains(&name) {
            accepted.push(name);
        }
    }
    let mut message = format!("The SSH server refused the login of {user}.");
    if !accepted.is_empty() {
        message += &format!(" It accepts: {}.", accepted.join(", "));
    }
    message
}

async fn with_key(
    handle: &mut Handle<KeyCheck>,
    user: &str,
    key: Arc<PrivateKey>,
) -> Result<Answer, Error> {
    let mut hash = None;
    if key.algorithm().is_rsa() {
        // A server that does not say what it accepts gets SHA-256, which is the most common.
        hash = handle.best_supported_rsa_hash().await?.unwrap_or(Some(HashAlg::Sha256));
        if hash.is_none() {
            return Ok(Answer::OldSignature);
        }
    }
    let key = PrivateKeyWithHashAlg::new(key, hash);
    Ok(handle.authenticate_publickey(user, key).await?.into())
}

/// Sends the password once. A second way to send it would count as a second failed login.
async fn with_password(
    handle: &mut Handle<KeyCheck>,
    user: &str,
    password: &Secret,
) -> Result<Answer, Error> {
    let methods = match handle.authenticate_none(user).await?.into() {
        Answer::Refused(methods) => methods,
        other => return Ok(other),
    };
    if methods.contains(&MethodKind::Password) {
        return Ok(handle.authenticate_password(user, password.expose()).await?.into());
    }
    if !methods.contains(&MethodKind::KeyboardInteractive) {
        return Ok(Answer::Refused(methods));
    }
    let mut reply = handle.authenticate_keyboard_interactive_start(user, None).await?;
    let mut answered = false;
    loop {
        let prompts = match reply {
            KeyboardInteractiveAuthResponse::Success => return Ok(Answer::Welcome),
            KeyboardInteractiveAuthResponse::Failure { remaining_methods, partial_success } => {
                return Ok(AuthResult::Failure { remaining_methods, partial_success }.into());
            }
            KeyboardInteractiveAuthResponse::InfoRequest { prompts, .. } => prompts,
        };
        let answers = match &*prompts {
            [] => Vec::new(),
            // What is typed for a password is hidden.
            [question] if !question.echo && !answered => {
                answered = true;
                vec![password.expose().clone()]
            }
            _ => return Ok(Answer::MoreWanted),
        };
        reply = handle.authenticate_keyboard_interactive_respond(answers).await?;
    }
}

/// A connection to a database through a tunnel, which stays open until the last one is dropped.
pub struct TunnelStream {
    inner: ChannelStream<Msg>,
    _tunnel: Arc<Tunnel>,
}

impl AsyncRead for TunnelStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for TunnelStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}
