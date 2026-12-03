//! Activity pulse bucketing over a rolling 2-hour window.

use rocky_proto::pipe::Status;

use super::ActivityRow;

/// Width of one pulse bucket in milliseconds (5 minutes).
pub const PULSE_BUCKET_MS: u64 = 300_000;

/// Number of buckets in the 2-hour pulse window.
pub const PULSE_BUCKETS: usize = 24;

/// Activity counts per 5-minute bucket from oldest (`0`) to newest (`23`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Pulse {
    pub counts: [u32; PULSE_BUCKETS],
    pub failed: [u32; PULSE_BUCKETS],
    pub total: u32,
    pub failed_total: u32,
}

/// Buckets rows updated within the last 2 hours into 24 five-minute slots.
///
/// Rows aged 2 hours or more are skipped. Rows dated in the future are clamped
/// to the newest bucket (`23`).
pub fn pulse<'a>(rows: impl Iterator<Item = &'a ActivityRow>, now_ms: u64) -> Pulse {
    let mut out = Pulse::default();
    let window_ms = PULSE_BUCKET_MS * (PULSE_BUCKETS as u64);
    for row in rows {
        let age = now_ms.saturating_sub(row.summary.updated_ms);
        if age >= window_ms {
            continue;
        }
        let buckets_ago = (age / PULSE_BUCKET_MS) as usize;
        let idx = (PULSE_BUCKETS - 1) - buckets_ago;
        out.counts[idx] = out.counts[idx].saturating_add(1);
        out.total = out.total.saturating_add(1);
        if row.summary.status == Status::Failed {
            out.failed[idx] = out.failed[idx].saturating_add(1);
            out.failed_total = out.failed_total.saturating_add(1);
        }
    }
    out
}
