use super::{
    edit::quote,
    event::{Event, FailKind, PgFail, Styles},
    tunnel::{SharedTunnel, Tunnel, TunnelStream},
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
    str::FromStr,
    sync::{Arc, Mutex, PoisonError, Weak},
    task::Context,
    time::Duration,
};
use tokio::{
    io::{self, AsyncRead, AsyncWrite, AsyncWriteExt, DuplexStream},
    sync::mpsc,
};
use tokio_postgres::{
    AsyncMessage, CancelToken, Client, Connection, config::Host, tls::MakeTlsConnect,
};
use tokio_postgres_rustls::MakeRustlsConnect;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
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
        // The same host can be another one from there.
        if let Some(ssh) = &self.ssh {
            let server = ssh.server();
            target.extend([server.host.clone(), server.port.to_string(), server.user.clone()]);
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
        let server = ssh.server();
        let port = if server.port == 22 { String::new() } else { format!(":{}", server.port) };
        format!("{place}, through {}@{}{port}", server.user, bare(&server.host))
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
}

/// The only way to stop what a connection is running. It knows how the server is reached.
pub struct Canceller {
    token: CancelToken,
    tls: MakeRustlsConnect,
    host: String,
    port: u16,
    /// The tunnel that the connection uses. It must not stay open for this.
    tunnel: Option<Weak<Tunnel>>,
}

impl Canceller {
    /// Asks Postgres to stop the running statement. That may come too late, and Postgres does not
    /// say whether it did. Fails when the server does not answer in time, because the caller may
    /// hold a tab meanwhile.
    ///
    /// The request can also stop whatever the connection runs next. Through a tunnel, Postgres has
    /// acted on it when this returns, so that can only happen to a caller that does not wait for
    /// the end, or that lets something else run meanwhile. Without a tunnel it may still be on its
    /// way: the library drops the connection as soon as it has written to it, and keeps to itself
    /// which address it was.
    pub async fn cancel(&self) -> Result<(), PgFail> {
        let address = address(&self.host, self.port);
        let Some(tunnel) = &self.tunnel else {
            return in_time(&address, self.token.cancel_query(self.tls.clone())).await;
        };
        // Without its tunnel the connection has ended, and what it was running too.
        let Some(tunnel) = tunnel.upgrade() else { return Ok(()) };
        let work = async {
            let stream = tunnel.stream(&self.host, self.port).await?;
            Ok::<_, PgFail>(self.ask(stream).await?)
        };
        in_time(&address, work).await.map_err(|fail| tunnel.explain(fail))
    }

    /// Sends the request, and waits until Postgres closes the connection. It does that after it has
    /// passed the request on.
    async fn ask(&self, stream: TunnelStream) -> Result<(), tokio_postgres::Error> {
        // The library gets one end of a pipe, because it would close the stream too early.
        let (near, far) = io::duplex(PIPE);
        let (mut from_library, mut to_library) = io::split(far);
        let (mut from_postgres, mut to_postgres) = io::split(stream);
        let there = async {
            let _ = io::copy(&mut from_library, &mut to_postgres).await;
            let _ = to_postgres.shutdown().await;
        };
        let back = async {
            let _ = io::copy(&mut from_postgres, &mut to_library).await;
            let _ = to_library.shutdown().await;
            // The library has gone if this has not ended yet. With TLS, more can follow.
            let _ = io::copy(&mut from_postgres, &mut io::sink()).await;
        };
        let request =
            self.token.cancel_query_raw(near, connector::<DuplexStream>(&self.tls, &self.host));
        tokio::join!(request, there, back).0
    }
}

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
    let late = || format!("{address} did not answer in 10 seconds.");
    result.map_err(|_| PgFail::new(FailKind::Connection, late()))?.map_err(Into::into)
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
            let (client, connection) = in_time(&address, config.connect(tls.clone())).await?;
            return Ok(self.connected(client, connection, tls, None));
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
        Ok(self.connected(client, connection, tls, Some(tunnel)))
    }

    /// Starts the work of a new connection.
    fn connected<S, T>(
        &self,
        client: Client,
        mut connection: Connection<S, T>,
        tls: MakeRustlsConnect,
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
            tunnel: tunnel.as_ref().map(Arc::downgrade),
        };
        let (sender, notices) = mpsc::channel(NOTICE_LIMIT);
        let lost = Arc::new(Mutex::new(None));
        let reason = lost.clone();
        let styles = Arc::new(Mutex::new(Styles::default()));
        let latest = styles.clone();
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
                        let fail = match &tunnel {
                            Some(tunnel) => tunnel.explain(e.into()),
                            None => e.into(),
                        };
                        // Record the reason before dropping the connection wakes any waiters.
                        *reason.lock().unwrap_or_else(PoisonError::into_inner) = Some(fail);
                        break;
                    }
                }
            }
        });
        Connected { client, canceller, notices, lost, styles }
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
