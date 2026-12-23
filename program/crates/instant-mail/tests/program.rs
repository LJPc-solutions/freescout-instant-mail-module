//! The program against a real Dovecot, with a shell script in place of FreeScout. Needs Docker.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tempfile::TempDir;
use testkit::{ImapServer, Mode, PASSWORD, Proxy, mail};

struct Program {
    directory: TempDir,
    child: Child,
}

fn mailbox(id: u32, port: u16, security: &str, user: &str, password: &str) -> Value {
    json!({"id": id, "host": "127.0.0.1", "port": port, "security": security, "username": user,
           "password": password, "folders": ["INBOX"]})
}

fn start(directory: &Path, hash: &str, mailboxes: Vec<Value>) -> Child {
    std::fs::write(directory.join("wanted"), hash).unwrap();
    let mut child =
        Command::new(std::env::var("INSTANT_MAIL_PROGRAM").unwrap_or(env!("CARGO_BIN_EXE_instant-mail").into()))
            .arg("run")
            .arg(directory)
            .stdin(Stdio::piped())
            .stderr(std::fs::File::options().create(true).append(true).open(directory.join("log")).unwrap())
            .spawn()
            .unwrap();
    let config = json!({"hash": hash, "fetch": ["/bin/sh", directory.join("fetch.sh")], "fetch_timeout": 20,
                        "mailboxes": mailboxes});
    child.stdin.take().unwrap().write_all(config.to_string().as_bytes()).unwrap();
    child
}

impl Program {
    fn start(mailboxes: Vec<Value>) -> Self {
        let directory = TempDir::new().unwrap();
        // Writes its arguments down and ends with the code in the file "code".
        let script = format!(
            "cd '{}'\necho \"$1\" >> fetches\necho ${{#INSTANT_MAIL_TITLE_SPACE}} > space\n[ -f slow ] && sleep 1\nexit $(cat code 2>/dev/null || echo 0)\n",
            directory.path().display()
        );
        std::fs::write(directory.path().join("fetch.sh"), script).unwrap();
        let child = start(directory.path(), "one", mailboxes);
        Self { directory, child }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.directory.path().join(name)
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.path(name)).unwrap_or_default()
    }

    fn fetches(&self) -> Vec<String> {
        self.read("fetches").lines().map(str::to_owned).collect()
    }

    fn state(&self, id: u32) -> String {
        let status: Value = serde_json::from_str(&self.read("status.json")).unwrap_or_default();
        status["mailboxes"][id.to_string()]["folders"]["INBOX"]["state"].as_str().unwrap_or("").to_owned()
    }

    async fn until(&self, what: &str, seconds: u64, check: impl Fn(&Self) -> bool) {
        let end = Instant::now() + Duration::from_secs(seconds);
        while !check(self) {
            assert!(Instant::now() < end, "no {what}; log:\n{}", self.read("log"));
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn ended(&mut self, seconds: u64) {
        let end = Instant::now() + Duration::from_secs(seconds);
        while self.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < end, "still running");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[tokio::test]
async fn fetches_only_the_mailbox_with_new_mail() {
    let server = ImapServer::start().await;
    server.deliver("a", "INBOX", &[mail("old")]).await;
    let program = Program::start(vec![
        mailbox(3, server.tls_port, "tls_unverified", "a", PASSWORD),
        mailbox(7, server.plain_port, "plain", "b", PASSWORD),
    ]);
    program.until("connection", 10, |p| p.state(3) == "idle" && p.state(7) == "idle").await;
    program
        .until("fetch of what was there", 5, |p| {
            let all = p.fetches().join(" ");
            all.contains('3') && all.contains('7')
        })
        .await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    let first = program.fetches().len();

    assert_eq!(program.read("space").trim(), "256", "room for the process title of PHP");

    let sent = Instant::now();
    server.deliver("a", "INBOX", &[mail("new")]).await;
    program.until("fetch", 5, |p| p.fetches()[first..] == ["--mailboxes=3"]).await;
    println!("fetch started after {:?}", sent.elapsed());
    server.deliver("b", "INBOX", &[mail("other")]).await;
    program.until("second fetch", 5, |p| p.fetches()[first..] == ["--mailboxes=3", "--mailboxes=7"]).await;
}

#[tokio::test]
async fn bundles_a_pile_of_mail_and_tries_again_when_busy() {
    let server = ImapServer::start().await;
    let program = Program::start(vec![mailbox(1, server.plain_port, "plain", "a", PASSWORD)]);
    program.until("first fetch", 10, |p| p.state(1) == "idle" && p.fetches().len() == 1).await;
    for n in 0..30 {
        server.deliver("a", "INBOX", &[mail(&format!("m{n}"))]).await;
    }
    tokio::time::sleep(Duration::from_secs(5)).await;
    let count = program.fetches().len();
    assert!((2..=7).contains(&count), "{count} fetches");

    std::fs::write(program.path("code"), "75").unwrap();
    server.deliver("a", "INBOX", &[mail("busy")]).await;
    program.until("busy fetch", 10, |p| p.fetches().len() == count + 1).await;
    std::fs::remove_file(program.path("code")).unwrap();
    program.until("another try", 10, |p| p.fetches().len() == count + 2).await;

    std::fs::write(program.path("code"), "1").unwrap();
    server.deliver("a", "INBOX", &[mail("broken")]).await;
    program.until("error on the page", 10, |p| p.read("status.json").contains("exit code 1")).await;
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert_eq!(program.fetches().len(), count + 3, "a failed fetch waits");
    std::fs::remove_file(program.path("code")).unwrap();
    program.until("repeat of the failed fetch", 35, |p| p.fetches().len() == count + 4).await;
    program.until("no error", 5, |p| !p.read("status.json").contains("exit code 1")).await;
    tokio::time::sleep(Duration::from_secs(33)).await;
    assert_eq!(program.fetches().len(), count + 4, "a good fetch is not repeated");
}

#[tokio::test]
async fn catches_up_after_a_lost_connection() {
    let server = ImapServer::start().await;
    let proxy = Proxy::start(server.plain_port, false).await;
    let program = Program::start(vec![mailbox(1, proxy.port, "plain", "a", PASSWORD)]);
    program.until("first fetch", 10, |p| p.state(1) == "idle" && p.fetches().len() == 1).await;
    proxy.set(Mode::Refuse);
    proxy.drop_connections();
    program.until("disconnect", 10, |p| p.state(1) == "disconnected").await;
    server.deliver("a", "INBOX", &[mail("meanwhile")]).await;
    proxy.set(Mode::Forward);
    program.until("fetch", 30, |p| p.fetches().len() == 2).await;
}

#[tokio::test]
async fn wrong_password_and_unknown_certificate_do_not_touch_the_others() {
    let server = ImapServer::start().await;
    let program = Program::start(vec![
        mailbox(1, server.plain_port, "plain", "a", "s3cret-wrong"),
        mailbox(2, server.tls_port, "tls", "b", PASSWORD),
        mailbox(3, server.plain_port, "plain", "c", PASSWORD),
    ]);
    program
        .until("states", 10, |p| p.state(1) == "refused" && p.state(2) == "disconnected" && p.state(3) == "idle")
        .await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(server.failed_logins("a"), 1);
    assert_eq!(program.fetches(), ["--mailboxes=3"], "the first fetch, only for the one that connects");
    server.deliver("c", "INBOX", &[mail("new")]).await;
    program.until("fetch", 5, |p| p.fetches() == ["--mailboxes=3", "--mailboxes=3"]).await;

    for entry in std::fs::read_dir(program.directory.path()).unwrap() {
        let text = String::from_utf8_lossy(&std::fs::read(entry.unwrap().path()).unwrap()).into_owned();
        assert!(!text.contains("s3cret-wrong") && !text.contains(PASSWORD));
    }
}

#[tokio::test]
async fn stops_when_it_is_not_wanted_and_runs_once() {
    let mut program = Program::start(vec![mailbox(1, 1, "plain", "a", PASSWORD)]);
    program.until("start", 10, |p| p.state(1) == "disconnected").await;

    let mut second = start(program.directory.path(), "one", vec![]);
    assert!(!second.wait().unwrap().success(), "a second copy stops");
    assert!(program.child.try_wait().unwrap().is_none());

    std::fs::write(program.path("wanted"), "two").unwrap();
    program.ended(5).await;

    program.child = start(program.directory.path(), "two", vec![]);
    program.until("restart", 5, |p| p.read("status.json").contains("two")).await;
    std::fs::File::options()
        .write(true)
        .open(program.path("wanted"))
        .unwrap()
        .set_modified(std::time::SystemTime::now() - Duration::from_secs(600))
        .unwrap();
    program.ended(5).await;

    program.child = start(program.directory.path(), "two", vec![]);
    program.until("restart", 5, |p| p.read("log").matches("started").count() == 3).await;
    std::fs::remove_file(program.path("wanted")).unwrap();
    program.ended(5).await;
}
