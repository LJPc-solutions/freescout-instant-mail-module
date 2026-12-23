//! Connecting and logging in, with a gate that never offers a refused password twice.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::Mutex;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName};
use tokio_rustls::rustls::{ClientConfig, RootCertStore, crypto::ring};

pub trait Stream: AsyncRead + AsyncWrite + Unpin + Send + fmt::Debug {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send + fmt::Debug> Stream for T {}

pub type Session = async_imap::Session<Box<dyn Stream>>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The server refused the login. Trying again can get our address blocked, so nobody does.
    #[error("login refused: {0}")]
    Rejected(String),
    #[error("timeout while {0}")]
    Timeout(&'static str),
    #[error("cannot connect: {0}")]
    Connect(String),
    #[error("connection lost")]
    Lost,
    #[error("folder {0} cannot be opened: {1}")]
    Folder(String, String),
    #[error("imap: {0}")]
    Imap(String),
    #[error("storing failed: {0}")]
    Sink(String),
}

impl From<async_imap::error::Error> for Error {
    fn from(error: async_imap::error::Error) -> Self {
        use async_imap::error::Error as Imap;
        match error {
            Imap::ConnectionLost => Error::Lost,
            Imap::Io(e) => Error::Connect(e.to_string()),
            // A parse error quotes the raw response, which can hold mail content.
            Imap::Parse(_) => Error::Imap("unreadable response".into()),
            other => Error::Imap(other.to_string()),
        }
    }
}

/// A password. Never shown by Debug.
#[derive(Clone)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Security {
    Tls,
    /// Only for a test server on this machine.
    Plain,
}

#[derive(Clone, Debug)]
pub struct Server {
    pub host: String,
    pub port: u16,
    pub security: Security,
    /// The name on the certificate, when `host` is another name or an IP address.
    pub tls_name: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Timing {
    pub connect_timeout: Duration,
    /// For one command, including the download of a whole message.
    pub command_timeout: Duration,
    /// Also the lifetime of one IDLE: a server that drops a notification is caught here.
    pub check_every: Duration,
    /// For servers without IDLE.
    pub poll_every: Duration,
    pub backoff_min: Duration,
    pub backoff_max: Duration,
    /// A connection that lived this long resets the backoff. Well under a minute: on a line that drops every minute
    /// the waits would otherwise grow to the maximum.
    pub stable_after: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(20),
            command_timeout: Duration::from_secs(60),
            check_every: Duration::from_secs(120),
            poll_every: Duration::from_secs(30),
            backoff_min: Duration::from_secs(2),
            backoff_max: Duration::from_secs(300),
            stable_after: Duration::from_secs(30),
        }
    }
}

/// TLS settings with the public roots plus `extra_roots`.
pub fn tls_config(extra_roots: Vec<CertificateDer<'static>>) -> Result<Arc<ClientConfig>, Error> {
    let mut roots = RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    for root in extra_roots {
        roots.add(root).map_err(|e| Error::Connect(format!("extra root certificate: {e}")))?;
    }
    // ring cross-compiles to ARM without a C toolchain of its own; aws-lc-rs would add that for post-quantum only.
    #[allow(deprecated)]
    let config = ClientConfig::builder_with_provider(Arc::new(ring::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|e| Error::Connect(e.to_string()))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(config))
}

/// One login on one server. All connections of an account share it, so that a refused password is offered once.
pub struct Mailbox {
    server: Server,
    username: String,
    password: Secret,
    tls: Arc<ClientConfig>,
    pub timing: Timing,
    refused: Mutex<Option<String>>,
}

impl Mailbox {
    pub fn new(server: Server, username: String, password: Secret, tls: Arc<ClientConfig>, timing: Timing) -> Self {
        Self { server, username, password, tls, timing, refused: Mutex::new(None) }
    }

    /// Runs one IMAP command within the command timeout.
    pub(crate) async fn command<T>(
        &self,
        what: &'static str,
        command: impl Future<Output = async_imap::error::Result<T>>,
    ) -> Result<T, Error> {
        match timeout(self.timing.command_timeout, command).await {
            Ok(result) => result.map_err(Error::from),
            Err(_) => Err(Error::Timeout(what)),
        }
    }

    async fn open(&self) -> Result<Box<dyn Stream>, Error> {
        let tcp = TcpStream::connect((self.server.host.as_str(), self.server.port))
            .await
            .map_err(|e| Error::Connect(e.to_string()))?;
        tcp.set_nodelay(true).map_err(|e| Error::Connect(e.to_string()))?;
        if self.server.security == Security::Plain {
            return Ok(Box::new(tcp));
        }
        let name = self.server.tls_name.as_deref().unwrap_or(&self.server.host);
        let name = ServerName::try_from(name.to_owned()).map_err(|e| Error::Connect(e.to_string()))?;
        let tls = TlsConnector::from(self.tls.clone())
            .connect(name, tcp)
            .await
            .map_err(|e| Error::Connect(format!("tls: {e}")))?;
        Ok(Box::new(tls))
    }

    pub async fn connect(&self) -> Result<Session, Error> {
        let client = timeout(self.timing.connect_timeout, async {
            let mut client = async_imap::Client::new(self.open().await?);
            match client.read_response().await {
                Ok(Some(_)) => Ok(client),
                Ok(None) => Err(Error::Lost),
                Err(e) => Err(Error::Connect(e.to_string())),
            }
        })
        .await
        .map_err(|_| Error::Timeout("connecting"))??;

        let mut refused = self.refused.lock().await;
        if let Some(reason) = &*refused {
            return Err(Error::Rejected(reason.clone()));
        }
        let login = async {
            // LOGIN carries ASCII only. A password with other characters needs SASL PLAIN.
            if self.username.is_ascii() && self.password.expose().is_ascii() {
                client.login(&self.username, self.password.expose()).await
            } else {
                let plain = Plain(format!("\0{}\0{}", self.username, self.password.expose()));
                client.authenticate("PLAIN", plain).await
            }
        };
        match timeout(self.timing.command_timeout, login).await {
            Err(_) => Err(Error::Timeout("logging in")),
            Ok(Ok(session)) => Ok(session),
            Ok(Err((error, _))) => {
                let error = classify_login(error);
                if let Error::Rejected(reason) = &error {
                    *refused = Some(reason.clone());
                }
                Err(error)
            }
        }
    }

    /// Opens a folder read only and gives its UIDVALIDITY and the UID the next message gets.
    pub(crate) async fn examine(&self, session: &mut Session, folder: &str) -> Result<(u32, Option<u32>, u32), Error> {
        let opened = self.command("opening the folder", session.examine(folder)).await.map_err(|e| match e {
            Error::Imap(reason) => Error::Folder(folder.to_owned(), reason),
            other => other,
        })?;
        let uidvalidity = opened
            .uid_validity
            .ok_or_else(|| Error::Folder(folder.to_owned(), "the server gives no UIDVALIDITY".into()))?;
        Ok((uidvalidity, opened.uid_next, opened.exists))
    }

    /// Logs in and opens every folder once, to check settings before they are stored.
    pub async fn verify(&self, folders: &[String]) -> Result<(), Error> {
        let mut session = self.connect().await?;
        for folder in folders {
            self.examine(&mut session, folder).await?;
        }
        // The settings are proven; a failing goodbye changes nothing.
        let _ = self.command("logging out", session.logout()).await;
        Ok(())
    }
}

struct Plain(String);

impl async_imap::Authenticator for Plain {
    type Response = Vec<u8>;

    fn process(&mut self, _challenge: &[u8]) -> Vec<u8> {
        self.0.clone().into_bytes()
    }
}

/// A NO without a reason counts as a refused password: stopping too early is visible, trying on gets us blocked.
/// RFC 5530 has codes for a server that is only busy or broken.
fn classify_login(error: async_imap::error::Error) -> Error {
    use async_imap::error::Error as Imap;
    let text = match error {
        Imap::No(text) | Imap::Bad(text) => text,
        Imap::Validate(e) => format!("the username or password holds a character IMAP cannot carry: {:?}", e.0),
        other => return other.into(),
    };
    let upper = text.to_uppercase();
    let busy = ["UNAVAILABLE", "[LIMIT]", "[INUSE]", "[SERVERBUG]", "TOO MANY SIMULTANEOUS CONNECTIONS"];
    if !upper.contains("AUTHENTICATIONFAILED") && busy.iter().any(|code| upper.contains(code)) {
        Error::Imap(text)
    } else {
        Error::Rejected(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no(text: &str) -> Error {
        classify_login(async_imap::error::Error::No(text.into()))
    }

    #[test]
    fn busy_server_is_not_a_refused_password() {
        assert!(matches!(no("[UNAVAILABLE] Temporary authentication failure"), Error::Imap(_)));
        assert!(matches!(no("[ALERT] Too many simultaneous connections. (Failure)"), Error::Imap(_)));
    }

    #[test]
    fn refused_and_unexplained_logins_stop() {
        assert!(matches!(no("[AUTHENTICATIONFAILED] Authentication failed."), Error::Rejected(_)));
        assert!(matches!(no("Login failed"), Error::Rejected(_)));
    }

    #[test]
    fn secret_is_not_printed() {
        assert_eq!(format!("{:?}", Secret::new("hunter2")), "Secret");
    }
}
