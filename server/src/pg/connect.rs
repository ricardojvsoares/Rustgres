use super::{
    edit::quote,
    event::{Event, FailKind, PgFail, Styles},
    tunnel::{SharedTunnel, SshServer, Tunnel, TunnelStream},
};
use crate::{secret::Secret, store::SslMode};
use futures_util::StreamExt;
use rustls::{
    ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::CryptoProvider,
    pki_types::{CertificateDer, ServerName, UnixTime, pem::PemObject},
};
use std::{
    future::{pending, ready},
    io::ErrorKind,
    net::SocketAddr,
    path::Path,
    pin::Pin,
    str::FromStr,
    sync::{Arc, Mutex, PoisonError, Weak},
    task::Context,
    time::Duration,
};
use tokio::{
    io::{self, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream},
    net::{TcpStream, lookup_host},
    sync::{mpsc, watch},
};
use tokio_postgres::{
    AsyncMessage, CancelToken, Client, Connection, Socket, config::Host, tls::MakeTlsConnect,
};
use tokio_postgres_rustls::MakeRustlsConnect;

pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Notices beyond this many unread ones are dropped, so a noisy loop cannot use up memory.
const NOTICE_LIMIT: usize = 1000;
/// Enough for a TLS handshake. More would only wait a moment.
const PIPE: usize = 16 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnConfig {
    pub host: String,
    pub port: u16,
    pub database: String,
    pub user: String,
    pub password: Option<Secret>,
    pub ssl_mode: SslMode,
    pub ca_cert: Option<String>,
    pub read_only: bool,
    /// Searched first for names without a schema.
    pub default_schema: Option<String>,
    /// The host and port are then as the SSH server sees them.
    pub ssh: Option<Arc<SharedTunnel>>,
}

impl ConnConfig {
    /// What tells the database behind this from any other. Holds nothing secret.
    pub fn target(&self) -> Vec<String> {
        let ConnConfig { host, port, database, user, .. } = self;
        let mut target = vec![host.clone(), port.to_string(), database.clone(), user.clone()];
        // The same host can be another one from there, and so can each server on the way.
        let way = self.ssh.iter().flat_map(|ssh| ssh.server().way());
        for (_, SshServer { host, port, user, .. }) in way {
            target.extend([host.clone(), port.to_string(), user.clone()]);
        }
        target
    }

    /// The same for the user, in a sentence such as "This is …".
    pub fn place(&self) -> String {
        let ConnConfig { host, port, database, user, .. } = self;
        // Without the brackets, an IPv6 address would seem to end with its port.
        let bare = |host: &str| if host.contains(':') { format!("[{host}]") } else { host.into() };
        let place = format!("the database {database} on {}:{port} as the user {user}", bare(host));
        let Some(ssh) = &self.ssh else { return place };
        let name = |(_, server): (_, &SshServer)| {
            let port = if server.port == 22 { String::new() } else { format!(":{}", server.port) };
            format!("{}@{}{port}", server.user, bare(&server.host))
        };
        let way: Vec<_> = ssh.server().way().into_iter().map(name).collect();
        format!("{place}, through {}", way.join(", then "))
    }
}

/// An open connection. `lost` holds the reason once Postgres has ended it.
pub struct Connected {
    pub client: Client,
    pub canceller: Canceller,
    pub notices: mpsc::Receiver<Event>,
    pub lost: Arc<Mutex<Option<PgFail>>>,
    /// How the session writes dates and intervals now.
    pub styles: Arc<Mutex<Styles>>,
    pub line: Line,
}

/// Closes a connection at once, whatever it is doing, and tells when it has closed.
#[derive(Clone)]
pub struct Line {
    close: mpsc::UnboundedSender<PgFail>,
    /// Its sender lives as long as the connection.
    open: watch::Receiver<()>,
}

impl Line {
    /// Postgres rolls back an open transaction. Whoever waits for an answer gets `reason`.
    pub async fn close(&self, reason: PgFail) {
        let _ = self.close.send(reason);
        self.closed().await;
    }

    pub async fn closed(&self) {
        let mut open = self.open.clone();
        while open.changed().await.is_ok() {}
    }
}

/// The only way to stop what a connection is running. It knows how the server is reached.
pub struct Canceller {
    token: CancelToken,
    tls: MakeRustlsConnect,
    host: String,
    port: u16,
    way: Way,
}

/// How the connection reached the server. A request to stop has to go to the same one, so names
/// are not looked up again.
enum Way {
    Tcp(SocketAddr),
    #[cfg(unix)]
    Socket(std::path::PathBuf),
    /// It must not stay open for this.
    Tunnel(Weak<Tunnel>),
}

/// A request to stop that was sent. It ends without an error when the server has closed the
/// connection, and with one when nobody will tell any more what became of the request.
pub type Sent = Pin<Box<dyn Future<Output = io::Result<()>> + Send>>;

impl Canceller {
    /// Asks Postgres to stop the running statement, and waits until it has passed that on. That may
    /// come too late, and Postgres does not say whether it did. Fails when the server does not
    /// answer in time, because the caller may hold a tab meanwhile.
    ///
    /// The request can also stop whatever the connection runs next, but not after this has returned
    /// without an error: Postgres closes the connection of a request after it has sent the signal
    /// to the process that works for ours. A signal that finds it between two statements is
    /// forgotten before it reads the next one. PgBouncer in session mode passes the request on and
    /// closes ours after Postgres has closed its own, so nothing comes later there either. Something
    /// between that closes ours earlier than that looks the same from here, and then the request can
    /// still stop what comes next.
    ///
    /// After an error, or when the caller does not wait, a request that was sent can still arrive.
    /// `Requests` keeps the statements of a session back for that long.
    pub async fn cancel(&self) -> Result<(), PgFail> {
        let work = async {
            // When the connection breaks off, waiting for longer would not tell more.
            let _ = self.send().await?.await;
            Ok::<_, PgFail>(())
        };
        in_time(&self.address(), work).await
    }

    /// Sends the request. The caller limits the time. Nothing was sent when this fails, or when it
    /// is dropped.
    pub(super) async fn send(&self) -> Result<Sent, PgFail> {
        let cannot = |e: io::Error| cannot_connect(&e);
        match &self.way {
            Way::Tcp(address) => {
                let stream = TcpStream::connect(address).await.map_err(cannot)?;
                // It only makes the request faster.
                let _ = stream.set_nodelay(true);
                Ok(self.ask(stream).await?)
            }
            #[cfg(unix)]
            Way::Socket(path) => {
                let stream = tokio::net::UnixStream::connect(path).await.map_err(cannot)?;
                Ok(self.ask(stream).await?)
            }
            Way::Tunnel(tunnel) => {
                // Without its tunnel the connection has ended, and what it was running too.
                let Some(tunnel) = tunnel.upgrade() else { return Ok(Box::pin(ready(Ok(())))) };
                let work = async {
                    let stream = tunnel.stream(&self.host, self.port).await?;
                    Ok::<_, PgFail>(self.ask(stream).await?)
                };
                work.await.map_err(|fail| tunnel.explain(fail))
            }
        }
    }

    async fn ask<S>(&self, stream: S) -> Result<Sent, tokio_postgres::Error>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        // The library gets one end of a pipe, because it would close the stream too early.
        let (near, far) = io::duplex(PIPE);
        let mut carried: Sent = Box::pin(carry(far, stream));
        let connector = connector::<DuplexStream>(&self.tls, &self.host);
        let request = self.token.cancel_query_raw(near, connector);
        tokio::pin!(request);
        let ended = tokio::select! {
            biased;
            sent = &mut request => {
                sent?;
                return Ok(carried);
            }
            ended = &mut carried => ended,
        };
        // The pipe has ended too, so the library does not wait for anything.
        request.await?;
        Ok(Box::pin(ready(ended)))
    }

    fn address(&self) -> String {
        address(&self.host, self.port)
    }

    pub(super) fn late(&self) -> PgFail {
        late(&self.address())
    }
}

/// Carries a request to the server, and its answers back, until the server closes the connection.
/// It is never closed from this side, because PgBouncer may take that for a client that has gone.
async fn carry(pipe: DuplexStream, stream: impl AsyncRead + AsyncWrite + Send) -> io::Result<()> {
    let (mut from_library, mut to_library) = io::split(pipe);
    let (mut from_server, mut to_server) = io::split(stream);
    let there = async {
        let _ = io::copy(&mut from_library, &mut to_server).await;
        pending().await
    };
    let back = async {
        let mut part = [0; 1024];
        loop {
            match from_server.read(&mut part).await {
                Ok(0) => return Ok(()),
                // The library has gone as soon as it has written the request.
                Ok(length) => drop(to_library.write_all(&part[..length]).await),
                // The server closed it before it had read everything, such as the goodbye of TLS.
                Err(e) if e.kind() == ErrorKind::ConnectionReset => return Ok(()),
                Err(e) => return Err(e),
            }
        }
    };
    tokio::select! {
        ended = back => ended,
        never = there => never,
    }
}

/// In the words that the library uses.
fn cannot_connect(e: &io::Error) -> PgFail {
    let kind = match e.kind() {
        ErrorKind::ConnectionRefused => FailKind::Refused,
        _ => FailKind::Connection,
    };
    PgFail::new(kind, format!("error connecting to server: {e}"))
}

type TlsStream = <MakeRustlsConnect as MakeTlsConnect<Socket>>::Stream;

fn address(host: &str, port: u16) -> String {
    format!("{host}:{port}")
}

/// Prepares TLS for a stream that is already there. A certificate has to name `host`.
fn connector<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
    tls: &MakeRustlsConnect,
    host: &str,
) -> <MakeRustlsConnect as MakeTlsConnect<S>>::TlsConnect {
    // Making it cannot fail.
    let Ok(connector) = MakeTlsConnect::<S>::make_tls_connect(&mut tls.clone(), host);
    connector
}

/// Limits all of the work. The library's own limit covers only the TCP connection, and a server
/// that accepts it can still be silent.
async fn in_time<T, E: Into<PgFail>>(
    address: &str,
    work: impl Future<Output = Result<T, E>>,
) -> Result<T, PgFail> {
    let result = tokio::time::timeout(CONNECT_TIMEOUT, work).await;
    result.map_err(|_| late(address))?.map_err(Into::into)
}

fn late(address: &str) -> PgFail {
    PgFail::new(FailKind::Connection, format!("{address} did not answer in 10 seconds."))
}

/// The options of a Postgres address whose values can have an `@`.
const TEXT_OPTIONS: [&str; 14] = [
    "application_name",
    "fallback_application_name",
    "options",
    "user",
    "password",
    "host",
    "dbname",
    "service",
    "passfile",
    "sslcert",
    "sslkey",
    "sslrootcert",
    "sslcrl",
    "krbsrvname",
];

/// Whether every `@` of an address stands where it can mean only one thing. In a password, an `@`
/// that is not written as `%40` ends it too early, and so does a `?`, which leaves the real `@`
/// among the options. The rest of the password would then be taken for a host or a database, and
/// those are shown and stored as they are.
fn is_clear(base: &str, query: &str) -> bool {
    let is_text =
        |pair: &str| pair.split_once('=').is_some_and(|(name, _)| TEXT_OPTIONS.contains(&name));
    base.matches('@').count() < 2
        && query.split('&').all(|pair| !pair.contains('@') || is_text(pair))
}

impl ConnConfig {
    pub fn from_url(url: &str) -> Result<ConnConfig, String> {
        let url = url.trim();
        if !url.starts_with("postgres://") && !url.starts_with("postgresql://") {
            return Err("The address must start with postgres://".into());
        }
        let (base, query) = url.split_once('?').unwrap_or((url, ""));
        // Not repeated, because nobody knows which part of it is the password.
        if !is_clear(base, query) {
            return Err("It is not clear what an @ in this address belongs to. In the user, \
                        password, database and options, write @ as %40, : as %3A, / as %2F, ? as \
                        %3F, # as %23 and % as %25."
                .into());
        }
        let mode = query.split('&').find_map(|pair| pair.strip_prefix("sslmode="));
        let ssl_mode = match mode {
            None | Some("allow") => SslMode::Prefer,
            Some("verify-ca") => SslMode::VerifyFull,
            // Not repeated, because `?sslmode=require;password=…` would show the password.
            Some(mode) => SslMode::parse(mode)
                .ok_or("Unknown sslmode. Use disable, prefer, require or verify-full.")?,
        };
        let parsed = tokio_postgres::Config::from_str(base)
            .map_err(|_| "This is not a valid Postgres address.".to_owned())?;
        let host = match parsed.get_hosts() {
            [] => "localhost".to_owned(),
            [Host::Tcp(host)] => host.clone(),
            _ => return Err("Use an address with one host name.".into()),
        };
        let user = parsed.get_user().unwrap_or("postgres").to_owned();
        let password = parsed
            .get_password()
            .map(|bytes| String::from_utf8(bytes.to_vec()))
            .transpose()
            .map_err(|_| "The password must be UTF-8 text.")?
            .map(Secret::from);
        Ok(ConnConfig {
            host,
            port: parsed.get_ports().first().copied().unwrap_or(5432),
            database: parsed.get_dbname().unwrap_or(&user).to_owned(),
            user,
            password,
            ssl_mode,
            ca_cert: None,
            read_only: false,
            default_schema: None,
            ssh: None,
        })
    }

    pub async fn connect(&self) -> Result<Connected, PgFail> {
        let mut config = tokio_postgres::Config::new();
        config
            .host(&self.host)
            .port(self.port)
            .dbname(&self.database)
            .user(&self.user)
            .application_name("Rustgres")
            .connect_timeout(CONNECT_TIMEOUT)
            .keepalives_idle(Duration::from_secs(60))
            .ssl_mode(match self.ssl_mode {
                SslMode::Disable => tokio_postgres::config::SslMode::Disable,
                SslMode::Prefer => tokio_postgres::config::SslMode::Prefer,
                SslMode::Require | SslMode::VerifyFull => tokio_postgres::config::SslMode::Require,
            });
        if let Some(password) = &self.password {
            config.password(password.expose());
        }
        // Startup options survive RESET ALL, unlike SET.
        let mut options = Vec::new();
        if self.read_only {
            options.push("-c default_transaction_read_only=on".to_owned());
        }
        if let Some(schema) = &self.default_schema {
            let path = format!("{},public", quote(schema));
            // Postgres splits the options at spaces that have no backslash before them.
            let path = path.replace('\\', "\\\\").replace(' ', "\\ ");
            options.push(format!("-c search_path={path}"));
        }
        if !options.is_empty() {
            config.options(options.join(" "));
        }
        let tls = MakeRustlsConnect::new(self.tls_config()?);
        let address = address(&self.host, self.port);
        let Some(shared) = &self.ssh else {
            let work = self.connect_directly(config, &tls);
            let (client, connection, way) = in_time(&address, work).await?;
            return Ok(self.connected(client, connection, tls, way, None));
        };
        let tunnel = shared.get().await?;
        let work = async {
            let stream = tunnel.stream(&self.host, self.port).await?;
            Ok::<_, PgFail>(
                config.connect_raw(stream, connector::<TunnelStream>(&tls, &self.host)).await?,
            )
        };
        let result = in_time(&address, work).await;
        let (client, connection) = result.map_err(|fail| tunnel.explain(fail))?;
        let way = Way::Tunnel(Arc::downgrade(&tunnel));
        Ok(self.connected(client, connection, tls, way, Some(tunnel)))
    }

    /// Tries all addresses of the host in turn, as the library does, because it does not tell
    /// which one it used.
    async fn connect_directly(
        &self,
        config: tokio_postgres::Config,
        tls: &MakeRustlsConnect,
    ) -> Result<(Client, Connection<Socket, TlsStream>, Way), PgFail> {
        #[cfg(unix)]
        if self.host.starts_with('/') {
            let (client, connection) = config.connect(tls.clone()).await?;
            let path = Path::new(&self.host).join(format!(".s.PGSQL.{}", self.port));
            return Ok((client, connection, Way::Socket(path)));
        }
        let found = lookup_host((self.host.as_str(), self.port)).await;
        let mut fail = None;
        for address in found.map_err(|e| cannot_connect(&e))? {
            // The certificate still has to name the host.
            match config.clone().hostaddr(address.ip()).connect(tls.clone()).await {
                Ok((client, connection)) => return Ok((client, connection, Way::Tcp(address))),
                Err(e) => fail = Some(e.into()),
            }
        }
        let none = || cannot_connect(&io::Error::other("the host has no address"));
        Err(fail.unwrap_or_else(none))
    }

    /// Starts the work of a new connection.
    fn connected<S, T>(
        &self,
        client: Client,
        mut connection: Connection<S, T>,
        tls: MakeRustlsConnect,
        way: Way,
        tunnel: Option<Arc<Tunnel>>,
    ) -> Connected
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
        T: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let canceller = Canceller {
            token: client.cancel_token(),
            tls,
            host: self.host.clone(),
            port: self.port,
            way,
        };
        let (sender, notices) = mpsc::channel(NOTICE_LIMIT);
        let lost = Arc::new(Mutex::new(None));
        let reason = lost.clone();
        let styles = Arc::new(Mutex::new(Styles::default()));
        let latest = styles.clone();
        let (close, mut closing) = mpsc::unbounded_channel();
        let (is_open, open) = watch::channel(());
        tokio::spawn(async move {
            let next = |cx: &mut Context<'_>| {
                let message = connection.poll_message(cx);
                // Postgres reports these by itself. A later request is sent only after this.
                let value = |name| connection.parameter(name).unwrap_or_default();
                let now = Styles::new(value("DateStyle"), value("IntervalStyle"));
                *latest.lock().unwrap_or_else(PoisonError::into_inner) = now;
                message
            };
            let mut messages = futures_util::stream::poll_fn(next);
            let work = async {
                while let Some(message) = messages.next().await {
                    match message {
                        Ok(AsyncMessage::Notice(notice)) => {
                            let _ = sender.try_send(Event::Notice {
                                severity: notice.severity().to_owned(),
                                message: notice.message().to_owned(),
                            });
                        }
                        Ok(_) => {}
                        Err(e) => {
                            return Some(match &tunnel {
                                Some(tunnel) => tunnel.explain(e.into()),
                                None => e.into(),
                            });
                        }
                    }
                }
                None
            };
            let fail = tokio::select! {
                fail = work => fail,
                Some(why) = closing.recv() => Some(why),
            };
            if fail.is_some() {
                // Record the reason before dropping the connection wakes any waiters.
                *reason.lock().unwrap_or_else(PoisonError::into_inner) = fail;
            }
            drop(connection);
            drop(is_open);
        });
        Connected { client, canceller, notices, lost, styles, line: Line { close, open } }
    }

    fn tls_config(&self) -> Result<ClientConfig, PgFail> {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let builder = ClientConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .map_err(|e| PgFail::new(FailKind::Connection, e.to_string()))?;
        if self.ssl_mode != SslMode::VerifyFull {
            // As in libpq, only verify-full checks who the server is.
            let verifier = Arc::new(AcceptAny(provider));
            return Ok(builder
                .dangerous()
                .with_custom_certificate_verifier(verifier)
                .with_no_client_auth());
        }
        let mut roots = RootCertStore::empty();
        match self.ca_cert.as_deref().filter(|pem| !pem.trim().is_empty()) {
            None => roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned()),
            Some(pem) => {
                let invalid = || {
                    PgFail::new(FailKind::Connection, "The CA certificate is not valid PEM text.")
                };
                for cert in CertificateDer::pem_slice_iter(pem.as_bytes()) {
                    roots.add(cert.map_err(|_| invalid())?).map_err(|_| invalid())?;
                }
                if roots.is_empty() {
                    return Err(invalid());
                }
            }
        }
        Ok(builder.with_root_certificates(roots).with_no_client_auth())
    }
}

#[derive(Debug)]
struct AcceptAny(Arc<CryptoProvider>);

impl ServerCertVerifier for AcceptAny {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let algorithms = &self.0.signature_verification_algorithms;
        rustls::crypto::verify_tls12_signature(message, cert, signature, algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let algorithms = &self.0.signature_verification_algorithms;
        rustls::crypto::verify_tls13_signature(message, cert, signature, algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}
