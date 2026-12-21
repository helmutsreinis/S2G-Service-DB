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
    parent: Option<Arc<Budget>>,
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
    pub fn nested(limit: Option<u64>, parent: Option<Arc<Budget>>) -> Self {
        Self {
            parent,
            ..Self::new(limit)
        }
    }
    pub fn available(&self) -> u64 {
        let local = self
            .limit
            .map_or(u64::MAX, |cap| cap.saturating_sub(self.used.load(Relaxed)));
        self.parent
            .as_ref()
            .map_or(local, |parent| local.min(parent.available()))
    }
    pub fn pressured(&self) -> bool {
        self.limit
            .is_some_and(|cap| cap > 0 && self.used.load(Relaxed) >= cap - cap / 8)
    }
    pub fn ceiling(&self) -> u64 {
        self.limit.unwrap_or(u64::MAX)
    }
    pub fn can_fit(&self, n: usize, reclaimable: usize) -> bool {
        self.limit.is_none_or(|cap| {
            cap.saturating_sub(self.used.load(Relaxed).saturating_sub(reclaimable as u64))
                >= n as u64
        })
    }
    fn reserve(&self, n: u64, error: Error) -> Result<()> {
        let parent_error = if matches!(error, Error::TempLimit) {
            Error::TempLimit
        } else {
            Error::MetadataLimit
        };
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
        if let Some(parent) = &self.parent
            && let Err(e) = parent.reserve(n, parent_error)
        {
            self.used.fetch_sub(n, Relaxed);
            self.rejected.fetch_add(1, Relaxed);
            return Err(e);
        }
        self.peak.fetch_max(old + n, Relaxed);
        Ok(())
    }
    pub fn take_disk(&self, n: u64) -> Result<()> {
        self.reserve(n, Error::TempLimit)
    }
    pub fn release(&self, n: u64) {
        self.used.fetch_sub(n, Relaxed);
        if let Some(parent) = &self.parent {
            parent.release(n);
        }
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
    pub fn decoded(self: &Arc<Self>, n: usize) -> Result<Lease> {
        self.reserve(n as u64, Error::DecodedLimit)?;
        Ok(Lease {
            budget: self.clone(),
            bytes: n as u64,
        })
    }
    pub fn transient(self: &Arc<Self>, n: usize) -> Result<Option<Lease>> {
        if self.limit.is_none() {
            return Ok(None);
        }
        self.reserve(n as u64, Error::TransientLimit)?;
        Ok(Some(Lease {
            budget: self.clone(),
            bytes: n as u64,
        }))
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

/// Shared ceilings for stores in one process. Clone the same handle into
/// each StorageProfile. Separate quotas keep cache pressure from consuming
/// the space needed to publish a checkpoint directory.
#[derive(Clone)]
pub struct MemoryGroup {
    pub(crate) decoded: Arc<Budget>,
    pub(crate) transient: Arc<Budget>,
    pub(crate) temp: Arc<Budget>,
    pub(crate) query: Arc<Budget>,
    pub(crate) peers: Arc<crate::pool::Peers>,
    pub(crate) cache: Arc<Budget>,
    pub(crate) dirty: Arc<Budget>,
    pub(crate) metadata: Arc<Budget>,
}
impl MemoryGroup {
    pub fn new(cache_bytes: u64, dirty_bytes: u64, metadata_bytes: u64) -> Self {
        let cap = |n| Arc::new(Budget::new(Some(n)));
        Self {
            peers: Default::default(),
            decoded: Arc::default(),
            transient: Arc::default(),
            temp: Arc::default(),
            query: Arc::default(),
            cache: cap(cache_bytes),
            dirty: cap(dirty_bytes),
            metadata: cap(metadata_bytes),
        }
    }
    /// Configure before cloning the group into participating store profiles.
    pub(crate) fn pressured(&self) -> bool {
        self.decoded.pressured()
            || self.dirty.pressured()
            || self.query.pressured()
            || self.transient.pressured()
    }
    pub fn with_query_bytes(mut self, bytes: u64) -> Self {
        self.query = Arc::new(Budget::new(Some(bytes)));
        self
    }
    pub fn with_decoded_bytes(mut self, bytes: u64) -> Self {
        self.decoded = Arc::new(Budget::new(Some(bytes)));
        self
    }
    pub fn with_transient_bytes(mut self, bytes: u64) -> Self {
        self.transient = Arc::new(Budget::new(Some(bytes)));
        self
    }
    pub fn with_temp_bytes(mut self, bytes: u64) -> Self {
        self.temp = Arc::new(Budget::new(Some(bytes)));
        self
    }
    pub fn stats(&self) -> Value {
        json!({"pressure":self.pressured(),"pressure_evictions":self.peers.pressure_evictions(),"decoded":self.decoded.stats(),"temp":self.temp.stats(),"transient":self.transient.stats(),"query":self.query.stats(),"redistributed_bytes":self.peers.moved(),"cache":self.cache.stats(),"dirty":self.dirty.stats(),"metadata":self.metadata.stats()})
    }
}

/// Retained operator state follows the owner, including suspended cursors.
#[derive(Default)]
pub(crate) struct QueryCharge(Option<Lease>, Option<Lease>);
impl QueryCharge {
    pub fn output(&mut self, pool: &crate::pool::Pool, v: &Value) -> Result<()> {
        let Some(g) = pool
            .memory
            .as_ref()
            .filter(|g| g.decoded.ceiling() != u64::MAX)
        else {
            return Ok(());
        };
        let bytes = size_of::<Value>() + crate::record::owned(v);
        if let Some(lease) = &mut self.1 {
            lease.budget.reserve(bytes as u64, Error::DecodedLimit)?;
            lease.bytes += bytes as u64;
        } else {
            self.1 = Some(g.decoded.decoded(bytes)?);
        }
        Ok(())
    }
    pub fn resize(&mut self, pool: &crate::pool::Pool, bytes: usize) -> Result<()> {
        let Some(group) = &pool.memory else {
            return Ok(());
        };
        let lease = self.0.get_or_insert_with(|| Lease {
            budget: group.query.clone(),
            bytes: 0,
        });
        let n = bytes as u64;
        if n > lease.bytes {
            lease.budget.reserve(n - lease.bytes, Error::QueryLimit)?;
            lease.bytes = n;
        } else if n < lease.bytes {
            lease.shrink_to(bytes);
        }
        Ok(())
    }
    pub fn add(&mut self, pool: &crate::pool::Pool, bytes: usize) -> Result<()> {
        let prior = self.0.as_ref().map_or(0, |l| l.bytes as usize);
        self.resize(pool, prior.checked_add(bytes).ok_or(Error::QueryLimit)?)
    }
}
/// Checkpoint target for newly written row pages. Index pages are independent.
#[derive(Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RowLayout {
    #[default]
    Standard,
    Small,
    Adaptive,
}
#[derive(Clone, Default)]
pub struct StorageProfile {
    pub pages: crate::PageOptions,
    pub limits: StorageLimits,
    pub memory: Option<MemoryGroup>,
    pub layout: RowLayout,
}
