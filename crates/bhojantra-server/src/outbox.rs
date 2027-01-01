//! Durable email / notification retry outbox schedule:
//! [60, 300, 900, 3600, 21600]s, resend cooldown 120s, max 5 resends/hr,
//! and operator alert flag after 3 consecutive failures.

use serde::{Deserialize, Serialize};

pub const RETRY_BACKOFF_SECS: [u64; 5] = [60, 300, 900, 3_600, 21_600];
pub const RESEND_COOLDOWN_SECS: u64 = 120;
pub const MAX_RESENDS_PER_HOUR: usize = 5;
pub const ALERT_AFTER_FAILS: u32 = 3;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutboxJob {
    pub id: u64,
    pub channel: String,
    pub template: String,
    pub recipient: String,
    pub reference: String,
    pub attempts: u32,
    pub next_retry_unix: u64,
    pub delivered: bool,
    pub alert_triggered: bool,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct RetryOutbox {
    pub jobs: Vec<OutboxJob>,
    pub resend_timestamps: Vec<(String, u64)>, // (reference, unix_secs)
    next_id: u64,
}

impl RetryOutbox {
    pub fn enqueue(&mut self, channel: &str, template: &str, recipient: &str, reference: &str, now: u64) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        self.jobs.push(OutboxJob {
            id,
            channel: channel.to_owned(),
            template: template.to_owned(),
            recipient: recipient.to_owned(),
            reference: reference.to_owned(),
            attempts: 0,
            next_retry_unix: now,
            delivered: false,
            alert_triggered: false,
            last_error: None,
        });
        id
    }

    pub fn record_failure(&mut self, job_id: u64, err: &str, now: u64) {
        if let Some(j) = self.jobs.iter_mut().find(|x| x.id == job_id) {
            j.attempts += 1;
            j.last_error = Some(err.to_owned());
            let idx = (j.attempts as usize).saturating_sub(1).min(RETRY_BACKOFF_SECS.len() - 1);
            j.next_retry_unix = now + RETRY_BACKOFF_SECS[idx];
            if j.attempts >= ALERT_AFTER_FAILS {
                j.alert_triggered = true;
            }
        }
    }

    /// Enforces 120s cooldown and max 5 resends per rolling hour per reference.
    pub fn can_resend(&mut self, reference: &str, now: u64) -> Result<(), &'static str> {
        let cutoff = now.saturating_sub(3_600);
        self.resend_timestamps.retain(|(_, ts)| *ts >= cutoff);
        let hits: Vec<u64> = self
            .resend_timestamps
            .iter()
            .filter(|(r, _)| r == reference)
            .map(|(_, ts)| *ts)
            .collect();
        if let Some(&last) = hits.last() {
            if now.saturating_sub(last) < RESEND_COOLDOWN_SECS {
                return Err("RESEND_COOLDOWN_120S");
            }
        }
        if hits.len() >= MAX_RESENDS_PER_HOUR {
            return Err("RESEND_HOURLY_LIMIT_5");
        }
        self.resend_timestamps.push((reference.to_owned(), now));
        Ok(())
    }
}
