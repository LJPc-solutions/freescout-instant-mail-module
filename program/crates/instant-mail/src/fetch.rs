//! Runs the fetch command of the module, one at a time.

use std::collections::BTreeSet;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use tokio::time::{Instant, sleep, sleep_until, timeout};

use crate::state::Shared;

/// A pile of mail becomes one fetch per this time.
const AT_MOST_EVERY: Duration = Duration::from_secs(2);
/// The exit code of the module when the regular fetch did not make room in time (EX_TEMPFAIL).
const BUSY: i32 = 75;
/// Why the module could not take the mutex of FreeScout, see Fetch.php.
const NO_MUTEX: i32 = 3;
const NO_TITLE: i32 = 4;
const BUSY_PAUSE: Duration = Duration::from_secs(5);

pub struct Command {
    pub line: Vec<String>,
    pub timeout: Duration,
}

pub async fn run(command: Command, shared: Arc<Shared>) {
    loop {
        let mailboxes = shared.requested().await;
        let started = Instant::now();
        match once(&command, &mailboxes).await {
            Ok(Some(0)) => shared.fetched(&mailboxes, None),
            Ok(Some(BUSY)) => {
                shared.log(&format!("fetching {mailboxes:?}: another fetch is busy, trying again"));
                shared.request(mailboxes);
                sleep(BUSY_PAUSE).await;
            }
            // Repeated after a while, see RETRY.
            Ok(Some(NO_MUTEX)) => {
                shared.fetched(&mailboxes, Some("FreeScout has not registered its fetch mutex".into()))
            }
            Ok(Some(NO_TITLE)) => shared.fetched(
                &mailboxes,
                Some(
                    "PHP cannot change its process title (cli_set_process_title), so FreeScout would not see the fetch"
                        .into(),
                ),
            ),
            Ok(Some(code)) => shared.fetched(&mailboxes, Some(format!("the fetch failed with exit code {code}"))),
            Ok(None) => shared.fetched(&mailboxes, Some("the fetch was killed".into())),
            Err(error) => shared.fetched(&mailboxes, Some(error)),
        }
        sleep_until(started + AT_MOST_EVERY).await;
    }
}

async fn once(command: &Command, mailboxes: &BTreeSet<u32>) -> Result<Option<i32>, String> {
    let ids: Vec<String> = mailboxes.iter().map(u32::to_string).collect();
    let mut child = tokio::process::Command::new(&command.line[0])
        .args(&command.line[1..])
        .arg(format!("--mailboxes={}", ids.join(",")))
        // A process title of PHP fits in the space of its arguments and environment, and cron gives little of that.
        .env("INSTANT_MAIL_TITLE_SPACE", "-".repeat(256))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("cannot start the fetch: {e}"))?;
    match timeout(command.timeout, child.wait()).await {
        Ok(status) => Ok(status.map_err(|e| e.to_string())?.code()),
        Err(_) => {
            child.kill().await.map_err(|e| format!("cannot stop the fetch: {e}"))?;
            Err("the fetch took too long".into())
        }
    }
}
