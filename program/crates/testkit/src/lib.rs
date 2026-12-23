//! A real IMAP server in Docker and a proxy in front of it that can misbehave.

use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

pub const PASSWORD: &str = "test-password";

fn docker(args: &[&str]) -> String {
    let output = Command::new("docker").args(args).output().expect("docker runs");
    assert!(output.status.success(), "docker {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

/// A Dovecot container, removed on drop.
pub struct ImapServer {
    container: String,
    pub plain_port: u16,
    pub tls_port: u16,
}

impl ImapServer {
    pub async fn start() -> Self {
        let context = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../tests/imap-server");
        docker(&["build", "-q", "-t", "instant-mail-imap", context]);
        // Fixed ports, because Docker hands out other ones after a restart.
        let (plain_port, tls_port) = (free_port(), free_port());
        let container = docker(&[
            "run",
            "-d",
            "--rm",
            "-p",
            &format!("127.0.0.1:{plain_port}:143"),
            "-p",
            &format!("127.0.0.1:{tls_port}:993"),
            "instant-mail-imap",
        ]);
        let server = Self { container, plain_port, tls_port };
        server.wait_until_up().await;
        server
    }

    async fn wait_until_up(&self) {
        for _ in 0..200 {
            if let Ok(mut tcp) = TcpStream::connect(("127.0.0.1", self.plain_port)).await {
                let mut greeting = [0; 4];
                if tcp.read_exact(&mut greeting).await.is_ok() && &greeting == b"* OK" {
                    return;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        panic!("the IMAP server does not come up");
    }

    pub async fn restart(&self) {
        docker(&["restart", "-t", "2", &self.container]);
        self.wait_until_up().await;
    }

    pub fn exec(&self, args: &[&str]) -> String {
        docker(&[&["exec", &self.container], args].concat())
    }

    pub async fn login(&self, user: &str) -> async_imap::Session<TcpStream> {
        let tcp = TcpStream::connect(("127.0.0.1", self.plain_port)).await.unwrap();
        tcp.set_nodelay(true).unwrap();
        let mut client = async_imap::Client::new(tcp);
        client.read_response().await.unwrap().unwrap();
        client.login(user, PASSWORD).await.map_err(|(e, _)| e).unwrap()
    }

    pub async fn deliver(&self, user: &str, folder: &str, messages: &[String]) {
        let mut session = self.login(user).await;
        for message in messages {
            session.append(folder, None, None, message.as_bytes()).await.unwrap();
        }
        session.logout().await.unwrap();
    }

    pub fn failed_logins(&self, user: &str) -> usize {
        let output = Command::new("docker").args(["logs", &self.container]).output().unwrap();
        String::from_utf8_lossy(&output.stderr)
            .lines()
            .filter(|line| {
                line.contains("imap-login") && line.contains("auth failed") && line.contains(&format!("user=<{user}>"))
            })
            .count()
    }
}

impl Drop for ImapServer {
    fn drop(&mut self) {
        let _ = Command::new("docker").args(["rm", "-f", &self.container]).output();
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

pub fn mail(subject: &str) -> String {
    format!(
        "From: Test <sender@example.com>\r\nTo: info@example.org\r\nSubject: {subject}\r\n\
         Message-ID: <{subject}@example.com>\r\nDate: Wed, 23 Dec 2026 12:00:00 +0100\r\n\r\nBody of {subject}\r\n"
    )
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mode {
    Forward,
    /// Connections stay open but nothing gets through, like a firewall that forgot them.
    Swallow,
    Refuse,
}

/// Forwards to a port on this machine.
pub struct Proxy {
    pub port: u16,
    pub connections: Arc<AtomicUsize>,
    mode: watch::Sender<Mode>,
    kill: watch::Sender<u64>,
}

impl Proxy {
    /// `hide_idle` takes IDLE out of the capabilities.
    pub async fn start(target: u16, hide_idle: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (mode, mode_rx) = watch::channel(Mode::Forward);
        let (kill, kill_rx) = watch::channel(0);
        let connections = Arc::new(AtomicUsize::new(0));
        let counter = connections.clone();
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                counter.fetch_add(1, Ordering::SeqCst);
                if *mode_rx.borrow() == Mode::Refuse {
                    continue;
                }
                let mut kill = kill_rx.clone();
                kill.mark_unchanged();
                let mode = mode_rx.clone();
                tokio::spawn(async move {
                    let Ok(server) = TcpStream::connect(("127.0.0.1", target)).await else { return };
                    client.set_nodelay(true).unwrap();
                    server.set_nodelay(true).unwrap();
                    let (client_read, client_write) = client.into_split();
                    let (server_read, server_write) = server.into_split();
                    tokio::select! {
                        _ = kill.changed() => {}
                        _ = pump(client_read, server_write, mode.clone(), false) => {}
                        _ = pump(server_read, client_write, mode, hide_idle) => {}
                    }
                });
            }
        });
        Self { port, connections, mode, kill }
    }

    pub fn set(&self, mode: Mode) {
        self.mode.send_replace(mode);
    }

    pub fn drop_connections(&self) {
        self.kill.send_modify(|n| *n += 1);
    }
}

async fn pump(
    mut from: tokio::net::tcp::OwnedReadHalf,
    mut to: tokio::net::tcp::OwnedWriteHalf,
    mode: watch::Receiver<Mode>,
    hide_idle: bool,
) {
    let mut buffer = vec![0; 16384];
    while let Ok(n @ 1..) = from.read(&mut buffer).await {
        if *mode.borrow() == Mode::Swallow {
            continue;
        }
        if hide_idle {
            while let Some(at) = buffer[..n].windows(5).position(|w| w == b" IDLE") {
                buffer[at + 1] = b'X';
            }
        }
        if to.write_all(&buffer[..n]).await.is_err() {
            return;
        }
    }
}

/// An HTTP server that records requests and answers what it is told to.
pub struct Receiver {
    pub port: u16,
    pub requests: Arc<std::sync::Mutex<Vec<Request>>>,
    answer: watch::Sender<String>,
    hang: Arc<AtomicBool>,
}

#[derive(Clone, Debug)]
pub struct Request {
    pub head: String,
    pub body: Vec<u8>,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case(name).then(|| value.trim())
        })
    }
}

impl Receiver {
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (answer, answer_rx) = watch::channel("200 OK".to_owned());
        let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
        let hang = Arc::new(AtomicBool::new(false));
        let (log, hanging) = (requests.clone(), hang.clone());
        tokio::spawn(async move {
            while let Ok((mut tcp, _)) = listener.accept().await {
                let (log, answer, hanging) = (log.clone(), answer_rx.clone(), hanging.clone());
                tokio::spawn(async move {
                    let mut data = Vec::new();
                    let mut buffer = vec![0; 65536];
                    let (head, start) = loop {
                        let Ok(n @ 1..) = tcp.read(&mut buffer).await else { return };
                        data.extend_from_slice(&buffer[..n]);
                        if let Some(at) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                            break (String::from_utf8_lossy(&data[..at]).into_owned(), at + 4);
                        }
                    };
                    let request = Request { head, body: Vec::new() };
                    let length: usize = request.header("content-length").map_or(0, |v| v.parse().unwrap());
                    while data.len() < start + length {
                        let Ok(n @ 1..) = tcp.read(&mut buffer).await else { return };
                        data.extend_from_slice(&buffer[..n]);
                    }
                    log.lock().unwrap().push(Request { body: data[start..].to_vec(), ..request });
                    if hanging.load(Ordering::SeqCst) {
                        std::future::pending::<()>().await;
                    }
                    let reply =
                        format!("HTTP/1.1 {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", *answer.borrow());
                    let _ = tcp.write_all(reply.as_bytes()).await;
                });
            }
        });
        Self { port, requests, answer, hang }
    }

    /// Status line, optionally followed by "\r\nHeader: value".
    pub fn answer(&self, status: &str) {
        self.answer.send_replace(status.to_owned());
    }

    pub fn hang(&self, on: bool) {
        self.hang.store(on, Ordering::SeqCst);
    }

    pub fn received(&self) -> Vec<Request> {
        self.requests.lock().unwrap().clone()
    }
}
