//! Shared accounting for a store, including work in progress and older views.
use crate::{Error, Result};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering::Relaxed},
};

/// Optional byte limits per open store. None preserves unbounded legacy behavior.
/// Zero disables the corresponding allocations. See docs/operations.md for scope.
#[derive(Clone, Copy, Default)]
pub struct StorageLimits {
    pub temp_bytes: Option<u64>,
    pub metadata_bytes: Option<u64>,
}

#[derive(Default)]
pub(crate) struct Budget {
    limit: Option<u64>,
    used: AtomicU64,
    peak: AtomicU64,
    rejected: AtomicU64,
}
impl Budget {
    pub fn new(limit: Option<u64>) -> Self {
        Self {
            limit,
            ..Default::default()
        }
    }
    fn reserve(&self, n: u64, error: Error) -> Result<()> {
        let old = self
            .used
            .try_update(Relaxed, Relaxed, |v| {
                v.checked_add(n)
                    .filter(|sum| self.limit.is_none_or(|cap| *sum <= cap))
            })
            .map_err(|_| {
                self.rejected.fetch_add(1, Relaxed);
                error
            })?;
        self.peak.fetch_max(old + n, Relaxed);
        Ok(())
    }
    pub fn take_disk(&self, n: u64) -> Result<()> {
        self.reserve(n, Error::TempLimit)
    }
    pub fn release(&self, n: u64) {
        self.used.fetch_sub(n, Relaxed);
    }
    pub fn metadata(self: &Arc<Self>, n: usize) -> Result<Arc<Lease>> {
        self.lease(n).map(Arc::new)
    }
    pub fn lease(self: &Arc<Self>, n: usize) -> Result<Lease> {
        self.reserve(n as u64, Error::MetadataLimit)?;
        Ok(Lease {
            budget: self.clone(),
            bytes: n as u64,
        })
    }
    pub fn stats(&self) -> Value {
        json!({"limit_bytes":self.limit,"used_bytes":self.used.load(Relaxed),
               "peak_bytes":self.peak.load(Relaxed),"rejected":self.rejected.load(Relaxed)})
    }
}
pub(crate) struct Lease {
    budget: Arc<Budget>,
    bytes: u64,
}
impl Lease {
    pub fn shrink_to(&mut self, n: usize) {
        let n = n as u64;
        self.budget.release(self.bytes - n);
        self.bytes = n;
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        self.budget.release(self.bytes);
    }
}
