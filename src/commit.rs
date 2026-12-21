use crate::{Result, fail};
use serde::Serialize;
use std::time::Duration;

// Bound expanded parameters and pipelines without allocating a second
// serialized copy of the complete request.
pub(crate) struct JsonBudget(pub usize);
impl std::io::Write for JsonBudget {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 = self
            .0
            .checked_sub(buf.len())
            .ok_or_else(|| std::io::Error::other("exceeded JSON budget"))?;
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Durable group commit controls. A single valid frame larger than the byte
/// target is written alone. All configurations sync before publication.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct CommitOptions {
    pub max_group: usize,
    pub max_bytes: usize,
    pub wait_us: u64,
}
impl Default for CommitOptions {
    fn default() -> Self {
        Self {
            max_group: 32,
            max_bytes: 4 << 20,
            wait_us: 0,
        }
    }
}
impl CommitOptions {
    pub(crate) fn validate(&self) -> Result<()> {
        if !(1..=128).contains(&self.max_group)
            || !(1024..=16 << 20).contains(&self.max_bytes)
            || self.wait_us > 5000
        {
            fail!("commit settings require group 1..128, bytes 1024..16777216 and wait 0..5000 us")
        }
        Ok(())
    }
}

/// Disjoint buckets with inclusive upper bounds in milliseconds, then overflow.
#[derive(Default, Debug, Serialize)]
pub(crate) struct LatencyHistogram([u64; 8]);
impl LatencyHistogram {
    pub fn observe(&mut self, ns: u64) {
        const UPPER: [u64; 7] = [
            1_000_000, 2_000_000, 4_000_000, 8_000_000, 16_000_000, 32_000_000, 64_000_000,
        ];
        self.0[UPPER.partition_point(|&limit| limit < ns)] += 1;
    }
}

#[test]
fn histogram_edges() {
    let mut h = LatencyHistogram::default();
    for n in [
        0,
        1_000_000,
        1_000_001,
        8_000_000,
        8_000_001,
        64_000_000,
        u64::MAX,
    ] {
        h.observe(n);
    }
    assert_eq!(h.0, [2, 1, 0, 1, 1, 0, 1, 1]);
}

/// Totals for successful groups since open. Queue and preparation sum per
/// request. Append, sync and publication are wall time per group.
#[derive(Default, Debug, Serialize)]
pub(crate) struct WriteStats {
    /// Ungrouped WAL commits (including DDL) are separate from group totals.
    pub direct_commits: u64,
    pub mirrored_flushes: u64,
    pub direct_append_ns: u64,
    pub direct_sync_ns: u64,
    pub direct_sync_histogram: LatencyHistogram,
    pub sync_histogram: LatencyHistogram,
    pub append_histogram: LatencyHistogram,
    pub prepare_histogram: LatencyHistogram,
    /// Physical syncs. A mixed group contributes to both group counters.
    pub flushes: u64,
    pub audit_groups: u64,
    pub mixed_groups: u64,
    pub shared_audit_frames: u64,
    pub audit_queue_ns: u64,
    pub audit_frames: u64,
    pub audit_bytes: u64,
    pub peak_audit_group: u64,
    pub groups: u64,
    pub frames: u64,
    pub bytes: u64,
    pub peak_group: usize,
    pub waits: u64,
    pub wait_ns: u64,
    pub max_overshoot_ns: u64,
    pub queue_ns: u64,
    pub prepare_ns: u64,
    pub apply_ns: u64,
    pub events_ns: u64,
    pub encode_ns: u64,
    pub append_ns: u64,
    pub sync_ns: u64,
    pub publish_ns: u64,
}

pub(crate) fn nanos(duration: Duration) -> u64 {
    duration.as_nanos().min(u64::MAX as u128) as u64
}
