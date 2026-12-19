//! One bounded admission window per open database. Track failed and pending
//! attempts together so concurrent requests cannot each spend the same slot.
use crate::{Error, Result};
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

const WINDOW: Duration = Duration::from_secs(30);
const PER_ACCOUNT: usize = 5;
const TOTAL: usize = 64;

struct Attempt {
    id: u64,
    started: Instant,
    account: String,
}
#[derive(Default)]
struct Window {
    last: u64,
    attempts: Vec<Attempt>,
}
impl Window {
    fn reserve(&mut self, account: &str, now: Instant) -> Result<u64> {
        self.attempts
            .retain(|a| now.saturating_duration_since(a.started) < WINDOW);
        if self.attempts.len() >= TOTAL
            || self
                .attempts
                .iter()
                .filter(|a| a.account == account)
                .count()
                >= PER_ACCOUNT
        {
            return Err(Error::Denied);
        }
        self.last = self.last.wrapping_add(1);
        self.attempts.push(Attempt {
            id: self.last,
            started: now,
            account: account.to_owned(),
        });
        Ok(self.last)
    }
}
#[derive(Default)]
pub(crate) struct Logins(Mutex<Window>);
impl Logins {
    pub fn check(&self, account: &str, verify: impl FnOnce() -> bool) -> Result<()> {
        let id = self
            .0
            .lock()
            .map_err(|_| Error::Denied)?
            .reserve(account, Instant::now())?;
        if !verify() {
            return Err(Error::Denied);
        }
        self.0
            .lock()
            .map_err(|_| Error::Denied)?
            .attempts
            .retain(|a| a.id != id);
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_windows_expire_without_permanent_accounts() -> Result<()> {
        let t = Instant::now();
        let mut w = Window::default();
        for _ in 0..PER_ACCOUNT {
            w.reserve("reader", t)?;
        }
        assert!(
            w.reserve("reader", t + WINDOW - Duration::from_millis(1))
                .is_err()
        );
        for i in PER_ACCOUNT..TOTAL {
            w.reserve(&format!("other{i}"), t)?;
        }
        assert!(w.reserve("unknown", t).is_err());
        w.reserve("reader", t + WINDOW)?;
        assert_eq!(w.attempts.len(), 1);
        Ok(())
    }
    #[test]
    fn correct_passwords_refund_only_their_own_slots() -> Result<()> {
        let l = Logins::default();
        for _ in 1..PER_ACCOUNT {
            assert!(l.check("r", || false).is_err());
        }
        for _ in 0..10 {
            l.check("r", || true)?
        }
        assert!(l.check("r", || false).is_err());
        assert!(
            l.check("r", || panic!("verification ran despite full window"))
                .is_err()
        );
        l.check("other", || true)
    }
}
