//! The watcher against a real Dovecot. Needs Docker.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use imap_watch::*;
use testkit::{ImapServer, Mode, PASSWORD, Proxy, mail};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct Memory {
    position: Mutex<Option<Position>>,
    seen: Mutex<Vec<(u32, u32, Instant)>>,
    resets: Mutex<Vec<(Position, Option<Position>)>>,
    statuses: Mutex<Vec<Status>>,
    fail: AtomicBool,
}

#[async_trait]
impl Sink for Memory {
    async fn position(&self) -> Result<Option<Position>, SinkError> {
        Ok(*self.position.lock().unwrap())
    }

    async fn start_at(&self, position: Position, replaces: Option<Position>) -> Result<(), SinkError> {
        *self.position.lock().unwrap() = Some(position);
        self.resets.lock().unwrap().push((position, replaces));
        Ok(())
    }

    async fn new_messages(&self, uidvalidity: u32, uids: &[u32]) -> Result<(), SinkError> {
        if self.fail.load(Ordering::SeqCst) {
            return Err("disk full".into());
        }
        let now = Instant::now();
        self.seen.lock().unwrap().extend(uids.iter().map(|uid| (uidvalidity, *uid, now)));
        *self.position.lock().unwrap() = Some(Position { uidvalidity, last_uid: *uids.last().unwrap() });
        Ok(())
    }

    async fn status(&self, status: Status) {
        self.statuses.lock().unwrap().push(status);
    }
}

impl Memory {
    fn uids(&self) -> Vec<u32> {
        self.seen.lock().unwrap().iter().map(|(_, uid, _)| *uid).collect()
    }

    fn watching(&self) -> usize {
        self.statuses.lock().unwrap().iter().filter(|s| matches!(s, Status::Watching { .. })).count()
    }

    async fn until(&self, what: &str, seconds: u64, check: impl Fn(&Self) -> bool) {
        let end = Instant::now() + Duration::from_secs(seconds);
        while !check(self) {
            assert!(
                Instant::now() < end,
                "waited for: {what}; seen {:?}, {:?}",
                self.uids(),
                self.statuses.lock().unwrap()
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}

fn quick() -> Timing {
    Timing {
        connect_timeout: Duration::from_secs(5),
        command_timeout: Duration::from_secs(2),
        check_every: Duration::from_secs(60),
        poll_every: Duration::from_millis(300),
        backoff_min: Duration::from_millis(100),
        backoff_max: Duration::from_secs(1),
        stable_after: Duration::from_secs(60),
    }
}

fn mailbox(port: u16, user: &str, password: &str, timing: Timing) -> Arc<Mailbox> {
    let server = Server { host: "127.0.0.1".into(), port, security: Security::Plain, tls_name: None };
    Arc::new(Mailbox::new(server, user.into(), Secret::new(password), tls_config(vec![]).unwrap(), timing))
}

fn start(mailbox: Arc<Mailbox>, folder: &str, sink: &Arc<Memory>) -> (CancellationToken, tokio::task::JoinHandle<()>) {
    let cancel = CancellationToken::new();
    (cancel.clone(), tokio::spawn(watch(mailbox, folder.into(), sink.clone(), cancel)))
}

/// Every message exactly once, in order.
fn assert_complete(sink: &Memory, first: u32, last: u32) {
    assert_eq!(sink.uids(), (first..=last).collect::<Vec<_>>());
}

#[tokio::test]
async fn follows_a_mailbox() {
    let server = ImapServer::start().await;
    server.deliver("a", "INBOX", &[mail("old-1"), mail("old-2")]).await;
    let proxy = Proxy::start(server.plain_port, false).await;
    let sink = Arc::new(Memory::default());
    let (cancel, task) = start(mailbox(proxy.port, "a", PASSWORD, quick()), "INBOX", &sink);
    sink.until("idle", 5, |s| s.watching() >= 1).await;
    assert_eq!(sink.uids(), [], "old mail is not reported");
    tokio::time::sleep(Duration::from_millis(300)).await;

    // One mail, over IDLE.
    let sent = Instant::now();
    server.deliver("a", "INBOX", &[mail("new-1")]).await;
    sink.until("first mail", 5, |s| s.uids().len() == 1).await;
    println!("one mail over IDLE: {:?}", sink.seen.lock().unwrap()[0].2 - sent);

    // 50 mails at once, from 5 connections.
    let batches = (0..5).map(|b| (0..10).map(|n| mail(&format!("bulk-{b}-{n}"))).collect::<Vec<_>>());
    futures::future::join_all(batches.map(|batch| {
        let server = &server;
        async move { server.deliver("a", "INBOX", &batch).await }
    }))
    .await;
    sink.until("50 mails", 10, |s| s.uids().len() >= 51).await;
    assert_complete(&sink, 3, 53);

    // Mail while the connection breaks, again and again.
    for n in 0..20 {
        proxy.drop_connections();
        server.deliver("a", "INBOX", &[mail(&format!("broken-{n}"))]).await;
    }
    sink.until("20 mails over broken connections", 20, |s| s.uids().len() >= 71).await;
    assert_complete(&sink, 3, 73);

    // Unreachable for a while.
    proxy.set(Mode::Refuse);
    proxy.drop_connections();
    server.deliver("a", "INBOX", &[mail("during-outage")]).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_complete(&sink, 3, 73);
    proxy.set(Mode::Forward);
    sink.until("mail from the outage", 10, |s| s.uids().len() >= 72).await;
    assert_complete(&sink, 3, 74);

    // Nothing was touched on the server.
    let flags = server.exec(&["doveadm", "fetch", "-u", "a", "flags", "mailbox", "INBOX"]);
    assert!(!flags.contains("Seen"), "{flags}");

    cancel.cancel();
    task.await.unwrap();
}

#[tokio::test]
async fn survives_a_restart_of_the_server() {
    let server = ImapServer::start().await;
    let sink = Arc::new(Memory::default());
    let (_cancel, _task) = start(mailbox(server.plain_port, "a", PASSWORD, quick()), "INBOX", &sink);
    sink.until("idle", 5, |s| s.watching() >= 1).await;
    for n in 0..3 {
        server.restart().await;
        server.deliver("a", "INBOX", &[mail(&format!("restart-{n}"))]).await;
    }
    sink.until("3 mails", 15, |s| s.uids().len() >= 3).await;
    assert_complete(&sink, 1, 3);
}

#[tokio::test]
async fn notices_a_silent_connection() {
    let server = ImapServer::start().await;
    let proxy = Proxy::start(server.plain_port, false).await;
    let sink = Arc::new(Memory::default());
    let timing = Timing { check_every: Duration::from_secs(2), command_timeout: Duration::from_secs(1), ..quick() };
    let (_cancel, _task) = start(mailbox(proxy.port, "a", PASSWORD, timing), "INBOX", &sink);
    sink.until("idle", 5, |s| s.watching() >= 1).await;
    proxy.set(Mode::Swallow);
    server.deliver("a", "INBOX", &[mail("unheard")]).await;
    sink.until("the watcher gives up", 8, |s| {
        s.statuses.lock().unwrap().iter().any(|s| matches!(s, Status::Retrying { .. }))
    })
    .await;
    proxy.set(Mode::Forward);
    sink.until("the mail", 10, |s| s.uids().len() == 1).await;
}

#[tokio::test]
async fn starts_over_when_uidvalidity_changes() {
    let server = ImapServer::start().await;
    let mut admin = server.login("a").await;
    admin.create("Work").await.unwrap();
    server.deliver("a", "Work", &[mail("w1"), mail("w2")]).await;
    let sink = Arc::new(Memory::default());
    let (cancel, task) = start(mailbox(server.plain_port, "a", PASSWORD, quick()), "Work", &sink);
    sink.until("idle", 5, |s| s.watching() >= 1).await;
    server.deliver("a", "Work", &[mail("w3")]).await;
    sink.until("w3", 5, |s| s.uids() == [3]).await;
    let old = sink.position.lock().unwrap().unwrap();

    // The same folder with another UIDVALIDITY, holding a message with a low UID.
    cancel.cancel();
    task.await.unwrap();
    admin.delete("Work").await.unwrap();
    // UIDVALIDITY is a time in seconds.
    tokio::time::sleep(Duration::from_secs(2)).await;
    admin.create("Work").await.unwrap();
    server.deliver("a", "Work", &[mail("x1")]).await;
    let (_cancel, _task) = start(mailbox(server.plain_port, "a", PASSWORD, quick()), "Work", &sink);
    sink.until("the reset", 5, |s| s.resets.lock().unwrap().len() == 2).await;
    let (new, replaced) = sink.resets.lock().unwrap()[1];
    assert_eq!(replaced, Some(old));
    assert_ne!(new.uidvalidity, old.uidvalidity);
    assert_eq!(new.last_uid, 1);
    server.deliver("a", "Work", &[mail("x2")]).await;
    sink.until("x2", 5, |s| s.uids() == [3, 2]).await;
}

#[tokio::test]
async fn offers_a_refused_password_once() {
    let server = ImapServer::start().await;
    let refused = mailbox(server.plain_port, "a", "wrong", quick());
    // Three folders share the account.
    let sinks: Vec<_> = (0..3).map(|_| Arc::new(Memory::default())).collect();
    let tasks: Vec<_> = sinks.iter().map(|sink| start(refused.clone(), "INBOX", sink).1).collect();
    for task in tasks {
        tokio::time::timeout(Duration::from_secs(5), task).await.expect("the watcher stops").unwrap();
    }
    for sink in &sinks {
        assert!(matches!(sink.statuses.lock().unwrap()[..], [Status::Rejected { .. }]));
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(server.failed_logins("a"), 1);
}

#[tokio::test]
async fn keeps_trying_when_the_server_is_only_busy() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut tcp, _)) = listener.accept().await {
            tokio::spawn(async move {
                tcp.write_all(b"* OK ready\r\n").await.unwrap();
                let mut buffer = [0; 500];
                let n = tcp.read(&mut buffer).await.unwrap();
                let line = String::from_utf8_lossy(&buffer[..n]).into_owned();
                let tag = line.split(' ').next().unwrap();
                tcp.write_all(format!("{tag} NO [UNAVAILABLE] Temporary failure\r\n").as_bytes()).await.unwrap();
            });
        }
    });
    let sink = Arc::new(Memory::default());
    let (_cancel, task) = start(mailbox(port, "a", PASSWORD, quick()), "INBOX", &sink);
    sink.until("3 attempts", 5, |s| s.statuses.lock().unwrap().len() >= 3).await;
    assert!(!task.is_finished());
}

#[tokio::test]
async fn polls_a_server_without_idle() {
    let server = ImapServer::start().await;
    let proxy = Proxy::start(server.plain_port, true).await;
    let sink = Arc::new(Memory::default());
    let (_cancel, _task) = start(mailbox(proxy.port, "a", PASSWORD, quick()), "INBOX", &sink);
    sink.until("polling", 5, |s| s.watching() >= 2).await;
    assert_eq!(sink.statuses.lock().unwrap()[0], Status::Watching { idle: false });
    server.deliver("a", "INBOX", &[mail("p1"), mail("p2")]).await;
    sink.until("2 mails", 5, |s| s.uids().len() == 2).await;
    assert_complete(&sink, 1, 2);
}

#[tokio::test]
async fn reports_again_when_storing_failed() {
    let server = ImapServer::start().await;
    let sink = Arc::new(Memory::default());
    let (_cancel, _task) = start(mailbox(server.plain_port, "a", PASSWORD, quick()), "INBOX", &sink);
    sink.until("idle", 5, |s| s.watching() >= 1).await;
    sink.fail.store(true, Ordering::SeqCst);
    server.deliver("a", "INBOX", &[mail("s1")]).await;
    sink.until("a failure", 5, |s| s.statuses.lock().unwrap().iter().any(|s| matches!(s, Status::Retrying { .. })))
        .await;
    sink.fail.store(false, Ordering::SeqCst);
    sink.until("the mail", 5, |s| s.uids() == [1]).await;
}

#[tokio::test]
async fn checks_the_certificate() {
    let server = ImapServer::start().await;
    let pem = server.exec(&["openssl", "x509", "-in", "/etc/dovecot/test.crt", "-outform", "PEM"]);
    let root = tls_root(&pem);
    let open = |roots, name: Option<&str>| {
        let settings = Server {
            host: "127.0.0.1".into(),
            port: server.tls_port,
            security: Security::Tls,
            tls_name: name.map(Into::into),
        };
        // Not ASCII, so this also goes over SASL PLAIN.
        Mailbox::new(settings, "zoë".into(), Secret::new(PASSWORD), tls_config(roots).unwrap(), quick())
    };
    open(vec![root.clone()], Some("imap.test")).verify(&["INBOX".into()]).await.unwrap();
    assert!(matches!(open(vec![], Some("imap.test")).verify(&[]).await, Err(Error::Connect(_))));
    assert!(matches!(open(vec![root.clone()], Some("other.test")).verify(&[]).await, Err(Error::Connect(_))));
    assert!(matches!(open(vec![root], None).verify(&[]).await, Err(Error::Connect(_))));
}

fn tls_root(pem: &str) -> tokio_rustls::rustls::pki_types::CertificateDer<'static> {
    use tokio_rustls::rustls::pki_types::pem::PemObject;
    tokio_rustls::rustls::pki_types::CertificateDer::from_pem_slice(pem.as_bytes()).unwrap()
}

/// Mail at random moments over a line that keeps failing. Runs for INSTANT_MAIL_SOAK_SECONDS.
#[tokio::test]
#[ignore = "takes as long as you ask"]
async fn soak() {
    let seconds: u64 = std::env::var("INSTANT_MAIL_SOAK_SECONDS").map_or(60, |v| v.parse().unwrap());
    let breaks_every: u64 = std::env::var("INSTANT_MAIL_SOAK_BREAK_SECONDS").map_or(20, |v| v.parse().unwrap());
    let server = ImapServer::start().await;
    let proxy = Proxy::start(server.plain_port, false).await;
    let sink = Arc::new(Memory::default());
    let (_cancel, _task) = start(mailbox(proxy.port, "a", PASSWORD, Timing::default()), "INBOX", &sink);
    sink.until("idle", 5, |s| s.watching() >= 1).await;
    let begin = Instant::now();
    let mut next_break = Duration::from_secs(breaks_every);
    let (mut sent, mut breaks) = (Vec::new(), 0);
    while begin.elapsed() < Duration::from_secs(seconds) {
        tokio::time::sleep(Duration::from_millis(rand::random_range(200..15_000))).await;
        if begin.elapsed() >= next_break {
            next_break += Duration::from_secs(breaks_every);
            breaks += 1;
            proxy.drop_connections();
        }
        let burst = if rand::random_range(0..10) == 0 { rand::random_range(2..30) } else { 1 };
        let mails: Vec<_> = (0..burst).map(|n| mail(&format!("soak-{}-{n}", sent.len()))).collect();
        server.deliver("a", "INBOX", &mails).await;
        sent.extend((0..burst).map(|_| Instant::now()));
    }
    sink.until("all mail", 400, |s| s.uids().len() >= sent.len()).await;
    let seen = sink.seen.lock().unwrap();
    let uids: BTreeSet<u32> = seen.iter().map(|(_, uid, _)| *uid).collect();
    assert_eq!((uids.len(), seen.len()), (sent.len(), sent.len()), "each mail exactly once");
    let mut delays: Vec<_> =
        seen.iter().zip(&sent).map(|((_, _, at), sent)| at.saturating_duration_since(*sent)).collect();
    delays.sort();
    println!(
        "soak: {} mails in {:?}, {breaks} broken connections, none missed, none double; after the append at most {:?} for half, {:?} for 90%, {:?} for all",
        sent.len(),
        begin.elapsed(),
        delays[delays.len() / 2],
        delays[delays.len() * 9 / 10],
        delays[delays.len() - 1]
    );
}
