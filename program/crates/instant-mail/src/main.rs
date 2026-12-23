//! Watches the mailboxes of one FreeScout installation and runs a fetch for a mailbox the moment mail arrives.
//!
//! The FreeScout module starts it as `instant-mail run <state directory>` with the settings as JSON on stdin, so
//! passwords are never in a file or on the command line. In the state directory:
//!
//! - `wanted`: written by the module every minute, holds the hash of the settings it wants. Another hash, no file or
//!   an old file means: stop. So nobody has to signal us, also not when the module is switched off.
//! - `lock`: held while we run.
//! - `status.json`: for the settings page.

mod fetch;
mod state;
mod tls;

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, bail};
use imap_watch::{Mailbox, Secret, Security, Server, Timing, watch};
use serde::Deserialize;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::state::{FolderSink, Shared};

/// The module renews `wanted` every minute.
const WANTED_MAX_AGE: Duration = Duration::from_secs(5 * 60);
/// FreeScout itself offers a refused password every minute, so this adds little.
const REFUSED_PAUSE: Duration = Duration::from_secs(15 * 60);

#[derive(Deserialize)]
struct Config {
    hash: String,
    fetch: Vec<String>,
    /// Seconds after which a fetch is given up.
    fetch_timeout: u64,
    mailboxes: Vec<MailboxConfig>,
}

#[derive(Clone, Deserialize)]
struct MailboxConfig {
    id: u32,
    host: String,
    port: u16,
    security: SecurityConfig,
    username: String,
    password: String,
    folders: Vec<String>,
}

#[derive(Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum SecurityConfig {
    Tls,
    /// "Validate Certificate" is off in FreeScout.
    TlsUnverified,
    Plain,
}

fn main() -> anyhow::Result<()> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match arguments.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["--version"] => {
            println!("{}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        ["run", directory] => run(Path::new(directory)),
        _ => bail!("usage: instant-mail run <state directory>"),
    }
}

fn run(directory: &Path) -> anyhow::Result<()> {
    detach();
    let mut json = String::new();
    std::io::stdin().read_to_string(&mut json).context("reading the settings")?;
    // The error of serde_json names a position, never a value of ours: the module makes the JSON.
    let config: Config = serde_json::from_str(&json).context("the settings are not valid")?;
    drop(json);
    if config.fetch.is_empty() {
        bail!("the settings hold no fetch command");
    }
    let _lock = lock(&directory.join("lock"))?;
    // One thread is plenty for waiting on sockets.
    tokio::runtime::Builder::new_current_thread().enable_all().build()?.block_on(work(directory.to_owned(), config))
}

/// Cuts the ties with the cron run that started us.
fn detach() {
    // SAFETY: plain system calls, before there are threads or open files of our own.
    unsafe {
        // Fails when we already lead a session, which is just as good.
        libc::setsid();
        // PHP can pass on files and sockets that it meant to close itself.
        let highest = libc::sysconf(libc::_SC_OPEN_MAX).clamp(256, 65536) as i32;
        for fd in 3..highest {
            libc::close(fd);
        }
    }
}

fn lock(path: &Path) -> anyhow::Result<File> {
    let file = OpenOptions::new().create(true).truncate(false).write(true).mode(0o600).open(path)?;
    // The module holds the lock for a moment when it checks whether we run.
    for _ in 0..20 {
        match file.try_lock() {
            Ok(()) => {
                file.set_len(0)?;
                write!(&file, "{}", std::process::id())?;
                return Ok(file);
            }
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(100)),
            Err(TryLockError::Error(error)) => return Err(error).context("locking"),
        }
    }
    bail!("already running")
}

async fn work(directory: PathBuf, config: Config) -> anyhow::Result<()> {
    let shared = Arc::new(Shared::new(directory.join("status.json"), config.hash.clone()));
    let verified = tls::verified()?;
    let unverified = tls::unverified()?;

    let mut tasks = JoinSet::new();
    let mut started = 0;
    for mailbox in config.mailboxes {
        for folder in mailbox.folders.clone() {
            let sink = Arc::new(FolderSink::new(shared.clone(), mailbox.id, folder.clone()));
            let tls = if mailbox.security == SecurityConfig::TlsUnverified { &unverified } else { &verified }.clone();
            let mailbox = mailbox.clone();
            // Not all connections at once: some servers take that for an attack.
            let wait = Duration::from_millis(100 * started);
            started += 1;
            tasks.spawn(async move {
                tokio::time::sleep(wait).await;
                loop {
                    let login = Mailbox::new(
                        Server {
                            host: mailbox.host.clone(),
                            port: mailbox.port,
                            security: match mailbox.security {
                                SecurityConfig::Plain => Security::Plain,
                                SecurityConfig::Tls | SecurityConfig::TlsUnverified => Security::Tls,
                            },
                            tls_name: None,
                        },
                        mailbox.username.clone(),
                        Secret::new(mailbox.password.clone()),
                        tls.clone(),
                        Timing::default(),
                    );
                    // Comes back only when the login is refused.
                    watch(Arc::new(login), folder.clone(), sink.clone(), CancellationToken::new()).await;
                    tokio::time::sleep(REFUSED_PAUSE).await;
                }
            });
        }
    }
    let command = fetch::Command { line: config.fetch, timeout: Duration::from_secs(config.fetch_timeout) };
    tasks.spawn(fetch::run(command, shared.clone()));
    shared.log(&format!("started, {started} folders"));

    let mut every_second = tokio::time::interval(Duration::from_secs(1));
    loop {
        tokio::select! {
            _ = every_second.tick() => {
                if let Some(reason) = unwanted(&directory.join("wanted"), &config.hash) {
                    // A fetch that is running finishes by itself.
                    shared.log(&format!("stopped: {reason}"));
                    return Ok(());
                }
                shared.write_status().context("writing status.json")?;
            }
            // None of the tasks ever ends, so this is a bug. Stop: the module starts us again.
            ended = tasks.join_next() => bail!("a task ended: {ended:?}"),
        }
    }
}

fn unwanted(path: &Path, hash: &str) -> Option<&'static str> {
    let Ok(wanted) = std::fs::read_to_string(path) else { return Some("no longer wanted") };
    if wanted != hash {
        return Some("other settings");
    }
    let age = std::fs::metadata(path).and_then(|m| m.modified()).ok().and_then(|at| at.elapsed().ok());
    // A time in the future gives no age, and the module sets it right within a minute.
    age.is_some_and(|age| age > WANTED_MAX_AGE).then_some("the FreeScout cron or the module is off")
}
