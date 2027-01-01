//! SSH servers for the tests: the way to the one in `compose.test.yaml`, and one that does odd
//! things which that one cannot be told to do.

use super::{TestDb, random};
use russh::{
    Channel, ChannelOpenFailure, Error, MethodKind, MethodSet, Preferred,
    keys::{
        PrivateKey, PublicKey, load_secret_key,
        ssh_key::{Cipher, Kdf, LineEnding, private::Ed25519Keypair},
    },
    server::{self, Auth, ChannelOpenHandle, Config, Msg, Response, Session, VerifiedPublicKey},
};
use rustgres::pg::{
    connect::ConnConfig,
    tunnel::{Login, SharedTunnel, SshServer},
};
use std::{
    borrow::Cow,
    fs,
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, copy_bidirectional},
    net::{
        TcpListener, TcpStream,
        tcp::{OwnedReadHalf, OwnedWriteHalf},
    },
    sync::watch,
};

/// A file that the test server made when it started.
pub fn file(name: &str) -> String {
    fs::read_to_string(format!("/keys/{name}")).unwrap()
}

pub fn public_key(name: &str) -> PublicKey {
    PublicKey::from_openssh(&file(name)).unwrap()
}

/// A private key that no server knows. In one run it is the same for the same number.
pub fn made_key(number: u8) -> PrivateKey {
    static SEED: LazyLock<[u8; 32]> = LazyLock::new(random);
    let mut seed = *SEED;
    seed[0] = number;
    PrivateKey::from(Ed25519Keypair::from_seed(&seed))
}

/// The file of such a key, the same for the same passphrase.
pub fn made_file(number: u8, passphrase: Option<&str>) -> String {
    let mut key = made_key(number);
    if let Some(passphrase) = passphrase {
        static SALT: LazyLock<[u8; 16]> = LazyLock::new(random);
        let kdf = Kdf::Bcrypt { salt: SALT.to_vec(), rounds: 1 };
        key = key.encrypt_with(Cipher::Aes256Ctr, kdf, 7, passphrase).unwrap();
    }
    key.to_openssh(LineEnding::LF).unwrap().to_string()
}

/// The public half of such a key, as a server shows it.
pub fn made_public(number: u8) -> String {
    made_key(number).public_key().to_openssh().unwrap()
}

/// The login with a private key that has no passphrase.
pub fn key() -> Login {
    Login::Key { key: file("ed25519-openssh.plain").into(), passphrase: None }
}

pub fn password(text: &str) -> Login {
    Login::Password(text.into())
}

/// The login with the password of the user `ana`.
pub fn right_password() -> Login {
    password(&file("password"))
}

/// The server of `compose.test.yaml`, with its key approved.
pub fn ssh(port: u16, login: Login) -> SshServer {
    SshServer {
        host: "ssh".into(),
        port,
        user: "ana".into(),
        login,
        approved: Some(public_key("host-a-ed25519.pub")),
        through: None,
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Network {
    Works,
    /// Nothing arrives any more, and nobody is told.
    Silent,
    /// Every connection is closed. New ones are refused until it works again.
    Cut,
}

/// The network between Rustgres and an SSH server, by default the usual one.
pub struct Line {
    pub port: u16,
    network: watch::Sender<Network>,
    open: Arc<AtomicUsize>,
    made: Arc<AtomicUsize>,
}

impl Line {
    pub async fn new() -> Line {
        Line::to("ssh", 22).await
    }

    pub async fn to(host: &'static str, port_there: u16) -> Line {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let network = watch::Sender::new(Network::Works);
        let (open, made) = (Arc::<AtomicUsize>::default(), Arc::<AtomicUsize>::default());
        let line = Line { port, network: network.clone(), open: open.clone(), made: made.clone() };
        tokio::spawn(async move {
            loop {
                let (near, _) = listener.accept().await.unwrap();
                if *network.borrow() == Network::Cut {
                    continue;
                }
                let far = TcpStream::connect((host, port_there)).await.unwrap();
                open.fetch_add(1, Ordering::SeqCst);
                made.fetch_add(1, Ordering::SeqCst);
                let (open, mut cut) = (open.clone(), network.subscribe());
                let ((from_near, to_near), (from_far, to_far)) =
                    (near.into_split(), far.into_split());
                let there = pass_on(from_near, to_far, network.subscribe());
                let back = pass_on(from_far, to_near, network.subscribe());
                tokio::spawn(async move {
                    tokio::select! {
                        _ = async { tokio::join!(there, back) } => {}
                        _ = cut.wait_for(|network| *network == Network::Cut) => {}
                    }
                    open.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        line
    }

    /// The way to the usual server through here.
    pub fn server(&self) -> SshServer {
        SshServer { host: "127.0.0.1".into(), port: self.port, ..ssh(22, key()) }
    }

    pub fn set(&self, network: Network) {
        self.network.send_replace(network);
    }

    /// How many connections were made so far.
    pub fn made(&self) -> usize {
        self.made.load(Ordering::SeqCst)
    }

    pub fn open(&self) -> usize {
        self.open.load(Ordering::SeqCst)
    }

    pub async fn until_closed(&self) {
        for _ in 0..200 {
            if self.open() == 0 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("{} connections are still open after 10 seconds", self.open());
    }

    pub fn lost(&self) -> String {
        format!("The SSH connection to 127.0.0.1:{} was lost.", self.port)
    }
}

async fn pass_on(
    mut from: OwnedReadHalf,
    mut to: OwnedWriteHalf,
    mut network: watch::Receiver<Network>,
) {
    let mut buffer = vec![0; 32 * 1024];
    loop {
        if network.wait_for(|network| *network != Network::Silent).await.is_err() {
            return;
        }
        let read = tokio::select! {
            read = from.read(&mut buffer) => read,
            _ = network.changed() => continue,
        };
        match read {
            Ok(length) if length > 0 => {
                if to.write_all(&buffer[..length]).await.is_err() {
                    return;
                }
            }
            _ => break,
        }
    }
    let _ = to.shutdown().await;
}

/// The way to the last of these servers, each of them reached through the one before it.
pub fn way(servers: impl IntoIterator<Item = SshServer>) -> SshServer {
    let join = |before, server| SshServer { through: Some(Box::new(before)), ..server };
    servers.into_iter().reduce(join).unwrap()
}

/// The same database, reached through this server.
pub fn through(db: &TestDb, server: SshServer) -> TestDb {
    let ssh = Some(Arc::new(SharedTunnel::new(server)));
    TestDb { config: ConnConfig { ssh, ..db.config.clone() }, ..db.clone() }
}

/// Where the key of an odd server comes from.
#[derive(Clone, Copy)]
pub enum HostKey {
    /// A file with a private key.
    File(&'static str),
    /// See [`made_key`].
    Made(u8),
}

impl HostKey {
    fn read(self) -> PrivateKey {
        match self {
            HostKey::File(name) => load_secret_key(format!("/keys/{name}"), None).unwrap(),
            HostKey::Made(number) => made_key(number),
        }
    }
}

/// How an odd server behaves. By default it lets everybody in and forwards every channel.
#[derive(Clone)]
pub struct Odd {
    pub key: HostKey,
    pub preferred: Preferred,
    /// The ways to log in that it names. None means that nobody has to.
    pub methods: Vec<MethodKind>,
    /// What it asks, and whether the answer is shown while it is typed.
    pub questions: &'static [(&'static str, bool)],
    pub login: Reaction,
    /// What it waits before it answers when a channel is opened. None means for ever.
    pub answers_after: Option<Duration>,
    /// Tries to open a channel to the client after the login.
    pub opens_channel: bool,
    /// What each channel after the first waits before it forwards anything.
    pub later: Duration,
}

/// What the odd server does with a login that has a password, a key or answers.
#[derive(Clone, Copy, PartialEq)]
pub enum Reaction {
    Accept,
    Refuse,
    /// Refuses it, and names no other way.
    RefuseAll,
    /// Accepts it, and wants a second one.
    WantMore,
    HangUp,
}

impl Default for Odd {
    fn default() -> Self {
        Odd {
            key: HostKey::Made(9),
            preferred: Preferred::default(),
            methods: Vec::new(),
            questions: &[],
            login: Reaction::Accept,
            answers_after: Some(Duration::ZERO),
            opens_channel: false,
            later: Duration::ZERO,
        }
    }
}

/// An odd server that runs.
pub struct Running {
    pub port: u16,
    odd: Odd,
    config: Arc<Mutex<Arc<Config>>>,
    heard: Arc<Mutex<Vec<String>>>,
    ended: Arc<AtomicUsize>,
}

impl Running {
    /// The way to this server, with its key approved.
    pub fn server(&self, login: Login) -> SshServer {
        let approved = Some(self.odd.key.read().public_key().clone());
        let (host, user) = ("127.0.0.1".into(), "ana".into());
        SshServer { host, port: self.port, user, login, approved, through: None }
    }

    /// From now on it shows another key.
    pub fn change_key(&mut self, key: HostKey) {
        self.odd.key = key;
        *self.config.lock().unwrap() = self.odd.config();
    }

    /// Everything that it was told, in order.
    pub fn heard(&self) -> Vec<String> {
        self.heard.lock().unwrap().clone()
    }

    /// How many connections have ended.
    pub fn ended(&self) -> usize {
        self.ended.load(Ordering::SeqCst)
    }
}

impl Odd {
    fn config(&self) -> Arc<Config> {
        let mut config = Config::default();
        config.keys = vec![self.key.read()];
        config.preferred = self.preferred.clone();
        config.auth_rejection_time = Duration::ZERO;
        config.methods = MethodSet::from(self.methods.as_slice());
        Arc::new(config)
    }

    pub async fn start(self) -> Running {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let heard = Arc::<Mutex<Vec<String>>>::default();
        let ended = Arc::<AtomicUsize>::default();
        let config = Arc::new(Mutex::new(self.config()));
        let running = Running {
            port,
            odd: self.clone(),
            config: config.clone(),
            heard: heard.clone(),
            ended: ended.clone(),
        };
        tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                heard.lock().unwrap().push("connected".into());
                let visit = Visit { odd: self.clone(), heard: heard.clone(), channels: 0 };
                let (config, ended) = (config.lock().unwrap().clone(), ended.clone());
                tokio::spawn(async move {
                    if let Ok(session) = server::run_stream(config, stream, visit).await {
                        let _ = session.await;
                    }
                    ended.fetch_add(1, Ordering::SeqCst);
                });
            }
        });
        running
    }
}

struct Visit {
    odd: Odd,
    heard: Arc<Mutex<Vec<String>>>,
    channels: usize,
}

impl Visit {
    fn hear(&self, what: String) {
        self.heard.lock().unwrap().push(what);
    }

    fn react(&self) -> Result<Auth, Error> {
        match self.odd.login {
            Reaction::Accept => Ok(Auth::Accept),
            Reaction::Refuse => Ok(Auth::reject()),
            Reaction::RefuseAll => Ok(Auth::Reject {
                proceed_with_methods: Some(MethodSet::empty()),
                partial_success: false,
            }),
            Reaction::WantMore => Ok(Auth::Reject {
                proceed_with_methods: Some(MethodSet::from(&[MethodKind::KeyboardInteractive][..])),
                partial_success: true,
            }),
            Reaction::HangUp => Err(Error::Disconnect),
        }
    }
}

impl server::Handler for Visit {
    type Error = Error;

    async fn auth_none(&mut self, user: &str) -> Result<Auth, Error> {
        self.hear(format!("user {user}"));
        Ok(if self.odd.methods.is_empty() { Auth::Accept } else { Auth::reject() })
    }

    async fn auth_password(&mut self, _: &str, password: &str) -> Result<Auth, Error> {
        self.hear(format!("password {password}"));
        self.react()
    }

    async fn auth_publickey(
        &mut self,
        user: &str,
        key: VerifiedPublicKey<'_>,
    ) -> Result<Auth, Error> {
        self.hear(format!("key of {user}: {}", key.algorithm));
        self.react()
    }

    async fn auth_keyboard_interactive<'a>(
        &'a mut self,
        _: &str,
        _: &str,
        response: Option<Response<'a>>,
    ) -> Result<Auth, Error> {
        let Some(answers) = response else {
            let ask = |&(text, shown): &(&'static str, bool)| (Cow::Borrowed(text), shown);
            return Ok(Auth::Partial {
                name: "".into(),
                instructions: "".into(),
                prompts: self.odd.questions.iter().map(ask).collect(),
            });
        };
        let answers = answers.map(|answer| String::from_utf8(answer.to_vec()).unwrap());
        self.hear(format!("answers {:?}", answers.collect::<Vec<_>>()));
        self.react()
    }

    async fn auth_succeeded(&mut self, session: &mut Session) -> Result<(), Error> {
        if self.odd.opens_channel {
            let (handle, heard) = (session.handle(), self.heard.clone());
            tokio::spawn(async move {
                let opened = handle.channel_open_forwarded_tcpip("127.0.0.1", 80, "127.0.0.1", 81);
                let how = if opened.await.is_ok() { "accepted" } else { "refused" };
                heard.lock().unwrap().push(format!("the client {how} a channel"));
            });
        }
        Ok(())
    }

    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<Msg>,
        host: &str,
        port: u32,
        _: &str,
        _: u32,
        reply: ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Error> {
        self.hear(format!("open {host}:{port}"));
        let Some(answers_after) = self.odd.answers_after else {
            tokio::spawn(async move {
                std::future::pending::<()>().await;
                drop((channel, reply));
            });
            return Ok(());
        };
        let heard = self.heard.clone();
        let wait = if self.channels > 0 { self.odd.later } else { Duration::ZERO };
        self.channels += 1;
        let to = (host.to_owned(), port as u16);
        tokio::spawn(async move {
            tokio::time::sleep(answers_after).await;
            let Ok(mut to) = TcpStream::connect(to).await else {
                return reply.reject(ChannelOpenFailure::ConnectFailed).await;
            };
            reply.accept().await;
            tokio::time::sleep(wait).await;
            let _ = copy_bidirectional(&mut channel.into_stream(), &mut to).await;
            heard.lock().unwrap().push("a channel closed".into());
        });
        Ok(())
    }
}
