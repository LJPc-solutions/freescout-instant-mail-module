//! Keeps one folder open and reports new UIDs.

use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use async_imap::extensions::idle::IdleResponse;
use async_imap::types::UnsolicitedResponse;
use async_trait::async_trait;
use rand::Rng;
use tokio::time::{Instant, sleep, timeout};
use tokio_util::sync::CancellationToken;

use crate::connection::{Error, Mailbox, Session};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Position {
    pub uidvalidity: u32,
    pub last_uid: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// Up to date with the server. Repeated at every check.
    Watching {
        idle: bool,
    },
    Retrying {
        error: String,
        after: Duration,
    },
    /// The login was refused and the watcher has stopped.
    Rejected {
        error: String,
    },
}

pub type SinkError = Box<dyn std::error::Error + Send + Sync>;

/// Where a watcher keeps its position and leaves its news.
#[async_trait]
pub trait Sink: Send + Sync {
    async fn position(&self) -> Result<Option<Position>, SinkError>;

    /// Start from here without reporting what is already there. `replaces` is the position that became worthless
    /// because the server gave the folder another UIDVALIDITY.
    async fn start_at(&self, position: Position, replaces: Option<Position>) -> Result<(), SinkError>;

    /// New messages, oldest first. Must store them together with the position of the last one: after an error the
    /// same UIDs come again.
    async fn new_messages(&self, uidvalidity: u32, uids: &[u32]) -> Result<(), SinkError>;

    async fn status(&self, status: Status);
}

fn sink_error(error: SinkError) -> Error {
    Error::Sink(error.to_string())
}

/// Watches until `cancel`, or until the server refuses the login.
pub async fn watch(mailbox: Arc<Mailbox>, folder: String, sink: Arc<dyn Sink>, cancel: CancellationToken) {
    let timing = mailbox.timing.clone();
    let mut backoff = timing.backoff_min;
    loop {
        let started = Instant::now();
        let error = tokio::select! {
            _ = cancel.cancelled() => return,
            result = watch_connection(&mailbox, &folder, &*sink) => match result {
                Ok(never) => match never {},
                Err(error) => error,
            },
        };
        if let Error::Rejected(error) = error {
            sink.status(Status::Rejected { error }).await;
            return;
        }
        if started.elapsed() >= timing.stable_after {
            backoff = timing.backoff_min;
        }
        // Jitter, so that all mailboxes of a restarted server do not come back at once.
        let after = backoff.mul_f64(rand::rng().random_range(0.75..1.25));
        sink.status(Status::Retrying { error: error.to_string(), after }).await;
        tokio::select! {
            _ = cancel.cancelled() => return,
            _ = sleep(after) => {}
        }
        backoff = (backoff * 2).min(timing.backoff_max);
    }
}

async fn watch_connection(mailbox: &Mailbox, folder: &str, sink: &dyn Sink) -> Result<Infallible, Error> {
    let mut session = mailbox.connect().await?;
    let can_idle = mailbox.command("asking for capabilities", session.capabilities()).await?.has_str("IDLE");
    let (uidvalidity, uid_next, exists) = mailbox.examine(&mut session, folder).await?;

    let known = sink.position().await.map_err(sink_error)?;
    let mut last_uid = match known {
        Some(position) if position.uidvalidity == uidvalidity => position.last_uid,
        replaces => {
            let last_uid = match uid_next {
                Some(next) => next.saturating_sub(1),
                None => highest_uid(mailbox, &mut session, exists).await?,
            };
            sink.start_at(Position { uidvalidity, last_uid }, replaces).await.map_err(sink_error)?;
            last_uid
        }
    };

    let unsolicited = session.unsolicited_responses.clone();
    // True when the server announced a message since the last call.
    let announced = || {
        let mut found = false;
        while let Ok(response) = unsolicited.try_recv() {
            found |= matches!(response, UnsolicitedResponse::Exists(_));
        }
        found
    };

    loop {
        announced();
        let query = format!("UID {}:*", last_uid.saturating_add(1));
        let found = mailbox.command("searching", session.uid_search(&query)).await?;
        // "n:*" always matches the last message, also when its UID is below n.
        let mut uids: Vec<u32> = found.into_iter().filter(|uid| *uid > last_uid).collect();
        uids.sort_unstable();
        if let Some(newest) = uids.last() {
            sink.new_messages(uidvalidity, &uids).await.map_err(sink_error)?;
            last_uid = *newest;
        }
        // A search on a lost connection comes back empty instead of failing. NOOP does fail.
        mailbox.command("checking the connection", session.noop()).await?;
        sink.status(Status::Watching { idle: can_idle }).await;
        if announced() {
            continue;
        }

        if !can_idle {
            sleep(mailbox.timing.poll_every).await;
            mailbox.command("checking the connection", session.noop()).await?;
            continue;
        }
        let mut idle = session.idle();
        mailbox.command("starting idle", idle.init()).await?;
        // What arrived between the search and IDLE is announced before the server says it is idling.
        if !announced() {
            let (wait, _interrupt) = idle.wait_with_timeout(mailbox.timing.check_every);
            // The timeout inside starts over at every "Still here" of the server, this one does not.
            match timeout(mailbox.timing.check_every, wait).await {
                Err(_) | Ok(Ok(IdleResponse::Timeout | IdleResponse::NewData(_))) => {}
                // Nobody interrupts here: this is how a closed connection looks.
                Ok(Ok(IdleResponse::ManualInterrupt)) => return Err(Error::Lost),
                Ok(Err(error)) => return Err(error.into()),
            }
        }
        session = mailbox.command("ending idle", idle.done()).await?;
    }
}

async fn highest_uid(mailbox: &Mailbox, session: &mut Session, exists: u32) -> Result<u32, Error> {
    if exists == 0 {
        return Ok(0);
    }
    let uids = mailbox.command("searching", session.uid_search("UID *")).await?;
    // Zero here would report the whole folder as new.
    uids.into_iter().max().ok_or_else(|| Error::Imap("the server does not tell the newest UID".into()))
}
