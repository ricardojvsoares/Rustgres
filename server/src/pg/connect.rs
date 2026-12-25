use super::{
    edit::quote,
    event::{Event, FailKind, PgFail, Styles},
};
use crate::store::SslMode;
use futures_util::StreamExt;
use rustls::{
    ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::CryptoProvider,
    pki_types::{CertificateDer, ServerName, UnixTime, pem::PemObject},
};
use std::{
    str::FromStr,
    sync::{Arc, Mutex, PoisonError},
    task::Context,
    time::Duration,
};
use tokio::sync::mpsc;
use tokio_postgres::{AsyncMessage, Client, config::Host};
use tokio_postgres_rustls::MakeRustlsConnect;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Notices beyond this many unread ones are dropped, so a noisy loop cannot use up memory.
const NOTICE_LIMIT: usize = 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnConfig {
    pub host: String,
    pub port: u16,
    pub database: String,
    pub user: String,
    pub password: Option<String>,
    pub ssl_mode: SslMode,
    pub ca_cert: Option<String>,
    pub read_only: bool,
    /// Searched first for names without a schema.
    pub default_schema: Option<String>,
}

/// An open connection. `lost` holds the reason once Postgres has ended it.
pub struct Connected {
    pub client: Client,
    pub tls: MakeRustlsConnect,
    pub notices: mpsc::Receiver<Event>,
    pub lost: Arc<Mutex<Option<PgFail>>>,
    /// How the session writes dates and intervals now.
    pub styles: Arc<Mutex<Styles>>,
}

impl ConnConfig {
    pub fn from_url(url: &str) -> Result<ConnConfig, String> {
        let url = url.trim();
        if !url.starts_with("postgres://") && !url.starts_with("postgresql://") {
            return Err("The address must start with postgres://".into());
        }
        let (base, query) = url.split_once('?').unwrap_or((url, ""));
        let mode = query.split('&').find_map(|pair| pair.strip_prefix("sslmode="));
        let ssl_mode = match mode {
            None | Some("allow") => SslMode::Prefer,
            Some("verify-ca") => SslMode::VerifyFull,
            Some(mode) => SslMode::parse(mode).ok_or(format!("Unknown sslmode {mode}"))?,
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
            .map_err(|_| "The password must be UTF-8 text.")?;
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
            config.password(password);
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
        // connect_timeout covers only the TCP connection, so also limit login.
        let connect = tokio::time::timeout(CONNECT_TIMEOUT, config.connect(tls.clone()));
        let (client, mut connection) = connect.await.map_err(|_| {
            let address = format!("{}:{}", self.host, self.port);
            PgFail::new(FailKind::Connection, format!("{address} did not answer in 10 seconds."))
        })??;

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
                        // Record the reason before dropping the connection wakes any waiters.
                        *reason.lock().unwrap_or_else(PoisonError::into_inner) = Some(e.into());
                        break;
                    }
                }
            }
        });
        Ok(Connected { client, tls, notices, lost, styles })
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
