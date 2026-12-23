//! What the watchers, the fetch loop and the settings page share.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use imap_watch::{Position, Sink, SinkError, Status};
use serde::Serialize;
use tokio::sync::Notify;

/// How often status.json is written when nothing changed. The settings page takes an old file for a stopped program.
const HEARTBEAT: Duration = Duration::from_secs(30);
/// The regular fetch of FreeScout is off while we run well, so a failed fetch is ours to repeat.
const RETRY: Duration = Duration::from_secs(30);

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Watching {
    Connecting,
    Idle,
    /// The server has no IDLE: we look every half minute.
    Polling,
    Disconnected,
    Refused,
}

#[derive(Clone, PartialEq, Serialize)]
struct Folder {
    state: Watching,
    error: Option<String>,
    since: u64,
}

#[derive(Clone, Default, PartialEq, Serialize)]
struct Fetches {
    last: Option<u64>,
    error: Option<String>,
}

#[derive(Default)]
struct Inner {
    pending: BTreeSet<u32>,
    /// Since when a fetch is asked for or running without one that ended.
    waiting_since: Option<u64>,
    retry_at: Option<tokio::time::Instant>,
    folders: BTreeMap<u32, BTreeMap<String, Folder>>,
    fetches: BTreeMap<u32, Fetches>,
    written: Option<Instant>,
}

pub struct Shared {
    path: PathBuf,
    hash: String,
    started: u64,
    inner: Mutex<Inner>,
    work: Notify,
}

#[derive(Serialize)]
struct Report<'a> {
    hash: &'a str,
    pid: u32,
    started: u64,
    updated: u64,
    waiting_since: Option<u64>,
    mailboxes: BTreeMap<u32, MailboxReport<'a>>,
}

#[derive(Serialize)]
struct MailboxReport<'a> {
    folders: &'a BTreeMap<String, Folder>,
    fetch: Option<&'a Fetches>,
}

impl Shared {
    pub fn new(path: PathBuf, hash: String) -> Self {
        Self { path, hash, started: now(), inner: Mutex::default(), work: Notify::new() }
    }

    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().expect("nothing panics while holding this lock")
    }

    /// One line in the log of the module. Never subjects, senders or passwords.
    pub fn log(&self, line: &str) {
        // Without a log there is nobody to tell.
        let _ = writeln!(std::io::stderr(), "{} {line}", now());
    }

    pub fn request(&self, mailboxes: impl IntoIterator<Item = u32>) {
        let mut inner = self.inner();
        inner.pending.extend(mailboxes);
        if inner.waiting_since.is_none() {
            inner.waiting_since = Some(now());
            inner.written = None;
        }
        drop(inner);
        self.work.notify_one();
    }

    /// The mailboxes with news or with a failed fetch, all at once.
    pub async fn requested(&self) -> BTreeSet<u32> {
        loop {
            let retry_at = {
                let mut inner = self.inner();
                if inner.retry_at.is_some_and(|at| at <= tokio::time::Instant::now()) {
                    inner.retry_at = None;
                    let failed: Vec<u32> =
                        inner.fetches.iter().filter(|(_, f)| f.error.is_some()).map(|(id, _)| *id).collect();
                    inner.pending.extend(failed);
                }
                let pending = std::mem::take(&mut inner.pending);
                if !pending.is_empty() {
                    return pending;
                }
                inner.retry_at
            };
            match retry_at {
                Some(at) => tokio::select! {
                    () = self.work.notified() => {}
                    () = tokio::time::sleep_until(at) => {}
                },
                None => self.work.notified().await,
            }
        }
    }

    pub fn fetched(&self, mailboxes: &BTreeSet<u32>, error: Option<String>) {
        if let Some(error) = &error {
            self.log(&format!("fetching {mailboxes:?}: {error}"));
        }
        let mut inner = self.inner();
        for id in mailboxes {
            let fetches = inner.fetches.entry(*id).or_default();
            if error.is_none() {
                fetches.last = Some(now());
            }
            fetches.error = error.clone();
        }
        if error.is_some() {
            inner.retry_at = Some(tokio::time::Instant::now() + RETRY);
        }
        inner.waiting_since = if inner.pending.is_empty() { None } else { Some(now()) };
        inner.written = None;
    }

    fn folder(&self, mailbox: u32, name: &str, state: Watching, error: Option<String>) {
        let mut inner = self.inner();
        let folders = inner.folders.entry(mailbox).or_default();
        let old = folders.get(name);
        if old.is_some_and(|old| old.state == state && old.error == error) {
            return;
        }
        let since = old.filter(|old| old.state == state).map_or_else(now, |old| old.since);
        folders.insert(name.to_owned(), Folder { state, error: error.clone(), since });
        inner.written = None;
        drop(inner);
        let error = error.map(|e| format!(": {e}")).unwrap_or_default();
        self.log(&format!("mailbox {mailbox}, {name}: {state:?}{error}"));
    }

    /// Writes status.json when something changed or the last one gets old.
    pub fn write_status(&self) -> std::io::Result<()> {
        let mut inner = self.inner();
        if inner.written.is_some_and(|at| at.elapsed() < HEARTBEAT) {
            return Ok(());
        }
        let mailboxes = inner
            .folders
            .iter()
            .map(|(id, folders)| (*id, MailboxReport { folders, fetch: inner.fetches.get(id) }))
            .collect();
        let report = Report {
            hash: &self.hash,
            pid: std::process::id(),
            started: self.started,
            updated: now(),
            waiting_since: inner.waiting_since,
            mailboxes,
        };
        let json = serde_json::to_vec(&report)?;
        let new = self.path.with_extension("new");
        std::fs::OpenOptions::new().create(true).truncate(true).write(true).mode(0o600).open(&new)?.write_all(&json)?;
        std::fs::rename(&new, &self.path)?;
        inner.written = Some(Instant::now());
        Ok(())
    }
}

/// Keeps the position of one folder in memory. Every start fetches once, for what came in before it.
pub struct FolderSink {
    shared: Arc<Shared>,
    mailbox: u32,
    folder: String,
    position: Mutex<Option<Position>>,
}

impl FolderSink {
    pub fn new(shared: Arc<Shared>, mailbox: u32, folder: String) -> Self {
        shared.folder(mailbox, &folder, Watching::Connecting, None);
        Self { shared, mailbox, folder, position: Mutex::new(None) }
    }

    fn set(&self, position: Position) {
        *self.position.lock().expect("nothing panics while holding this lock") = Some(position);
    }
}

#[async_trait]
impl Sink for FolderSink {
    async fn position(&self) -> Result<Option<Position>, SinkError> {
        Ok(*self.position.lock().expect("nothing panics while holding this lock"))
    }

    async fn start_at(&self, position: Position, _replaces: Option<Position>) -> Result<(), SinkError> {
        self.set(position);
        // There can be new mail among what is there: from when we did not run, or because the server numbered the
        // folder anew.
        self.shared.request([self.mailbox]);
        Ok(())
    }

    async fn new_messages(&self, uidvalidity: u32, uids: &[u32]) -> Result<(), SinkError> {
        if let Some(last_uid) = uids.last().copied() {
            self.set(Position { uidvalidity, last_uid });
            self.shared.request([self.mailbox]);
        }
        Ok(())
    }

    async fn status(&self, status: Status) {
        let (state, error) = match status {
            Status::Watching { idle: true } => (Watching::Idle, None),
            Status::Watching { idle: false } => (Watching::Polling, None),
            Status::Retrying { error, .. } => (Watching::Disconnected, Some(readable(&error))),
            Status::Rejected { error } => (Watching::Refused, Some(readable(&error))),
        };
        self.shared.folder(self.mailbox, &self.folder, state, error);
    }
}

/// Takes the words of the server out of the debug text of async-imap, and leaves out links to manuals.
fn readable(error: &str) -> String {
    let error = match error.split_once("info: Some(\"") {
        Some((_, info)) => info.trim_end_matches(['"', ')']),
        None => error.split(": https://").next().unwrap_or(error),
    };
    error.chars().take(200).collect()
}

#[cfg(test)]
mod tests {
    use super::readable;

    #[test]
    fn errors_are_readable() {
        assert_eq!(
            readable("code: None, info: Some(\"[AUTHENTICATIONFAILED] Authentication failed.\")"),
            "[AUTHENTICATIONFAILED] Authentication failed."
        );
        assert_eq!(readable("cannot connect: closed: https://docs.rs/x"), "cannot connect: closed");
        assert_eq!(readable("connection lost"), "connection lost");
    }
}
