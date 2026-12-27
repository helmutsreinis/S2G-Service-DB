//! Admission and shutdown share one lock. A permit belongs to the actual
//! caller doing the work, never to the future waiting for its result.
use super::*;

#[derive(Default)]
struct Counts {
    closing: bool,
    active: usize,
}

#[derive(Default)]
pub(super) struct Drain {
    state: Mutex<Counts>,
    idle: Condvar,
    #[cfg(feature = "network")]
    stop: tokio::sync::watch::Sender<bool>,
}

pub(crate) struct Permit(Database);
impl Drop for Permit {
    fn drop(&mut self) {
        let drain = &self.0.0.drain;
        let mut state = drain.state.lock().unwrap_or_else(|e| e.into_inner());
        state.active -= 1;
        if state.active == 0 && state.closing {
            drain.idle.notify_all();
        }
    }
}

impl Database {
    pub(crate) fn enter(&self) -> Result<Permit> {
        let mut state = self.0.drain.state.lock().map_err(|_| Error::Unknown)?;
        if state.closing {
            return Err(Error::ShuttingDown);
        }
        state.active += 1;
        Ok(Permit(self.clone()))
    }
    /// Stop new commands and signal listeners and the dispatcher. Idempotent.
    pub fn stop_admission(&self) {
        let drain = &self.0.drain;
        let mut state = drain.state.lock().unwrap_or_else(|e| e.into_inner());
        state.closing = true;
        #[cfg(feature = "network")]
        drain.stop.send_replace(true);
    }

    /// Wait for all admitted commands and webhook workers, then check the WAL.
    /// Call on a blocking thread. Drop all handles to release the store lock.
    pub fn shutdown(&self) -> Result<()> {
        self.stop_admission();
        let drain = &self.0.drain;
        let state = drain.state.lock().map_err(|_| Error::Unknown)?;
        drop(
            drain
                .idle
                .wait_while(state, |s| s.active != 0)
                .map_err(|_| Error::Unknown)?,
        );
        self.0.retired.drain();
        let exported = self.finish_export();
        self.0.log_or_halt().finish()?;
        exported
    }

    #[cfg(feature = "network")]
    pub async fn stopping(&self) {
        let mut stop = self.0.drain.stop.subscribe();
        let _ = stop.wait_for(|s| *s).await;
    }

    #[cfg(feature = "network")]
    pub(crate) fn closing(&self) -> bool {
        *self.0.drain.stop.borrow()
    }
}
