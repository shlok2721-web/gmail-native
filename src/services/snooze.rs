//! Wakes due snoozed conversations. The schedule itself is `models::snooze`; this is the
//! part that talks to Gmail.

use crate::errors::{AppError, Result};
use crate::gmail::actions::WakeOutcome;
use crate::gmail::client::{gather_bounded, BoxFuture, GmailClient};
use crate::models::thread::ThreadId;

const WAKE_CONCURRENCY: usize = 4;

/// Outcome of one wake-up round.
#[derive(Debug, Default)]
pub struct WakeReport {
    /// Back in the inbox: forget them.
    pub woken: Vec<String>,
    /// Deleted in the meantime: forget them too.
    pub gone: Vec<String>,
    /// The first failure, if any. Failed items stay scheduled and are retried at the next tick.
    pub error: Option<AppError>,
}

pub async fn wake_all(client: &GmailClient, ids: Vec<String>) -> WakeReport {
    let tasks: Vec<BoxFuture<(String, Result<WakeOutcome>)>> = ids
        .into_iter()
        .map(|id| {
            let client = client.clone();
            Box::pin(async move {
                let outcome = client.wake_thread(&ThreadId::new(id.as_str())).await;
                (id, outcome)
            }) as BoxFuture<(String, Result<WakeOutcome>)>
        })
        .collect();

    let mut report = WakeReport::default();
    for (id, outcome) in gather_bounded(WAKE_CONCURRENCY, tasks)
        .await
        .into_iter()
        .flatten()
    {
        match outcome {
            Ok(WakeOutcome::Woken) => report.woken.push(id),
            Ok(WakeOutcome::Gone) => report.gone.push(id),
            Err(error) => {
                report.error.get_or_insert(error);
            }
        }
    }
    report
}
