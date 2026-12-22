//! Reserve zero-initialized extents on the active Linux WAL. PC17 readers
//! treat EOF as the end of the last frame, even after an unclean shutdown.
//! Never extend EOF, overwrite existing data or persist a second length.
use super::{Error, File, Result};
use rustix::{
    fs::{FallocateFlags, fallocate},
    io::Errno,
};

// Limit unused space retained by each generation. No reservation is needed
// for an empty checkpoint or a log opened only for recovery or inspection.
const SEGMENT: u64 = 256 * 1024;

#[derive(Default)]
pub(super) enum Reservation {
    #[default]
    Empty,
    Through(u64),
    Disabled,
}

impl Reservation {
    pub(super) fn prepare(&mut self, file: &File, bytes: u64, len: usize) -> Result<()> {
        self.ensure(bytes, len, |offset, size| {
            fallocate(file, FallocateFlags::KEEP_SIZE, offset, size)
        })
    }

    fn ensure(
        &mut self,
        bytes: u64,
        len: usize,
        allocate: impl FnOnce(u64, u64) -> rustix::io::Result<()>,
    ) -> Result<()> {
        let start = match *self {
            Self::Disabled => return Ok(()),
            Self::Through(end) => end.max(bytes),
            Self::Empty => bytes,
        };
        let end = bytes.checked_add(len as u64).ok_or(Error::Unknown)?;
        if end <= start {
            return Ok(());
        }
        let limit = end
            .checked_next_multiple_of(SEGMENT)
            .ok_or(Error::Unknown)?;
        *self = match allocate(start, limit - start) {
            Ok(()) => Self::Through(limit),
            // Unsupported or insufficient room for the speculative suffix.
            // Let the exact append and its barrier determine success.
            Err(
                Errno::NOTSUP
                | Errno::NOSYS
                | Errno::INVAL
                | Errno::PERM
                | Errno::NOSPC
                | Errno::DQUOT
                | Errno::FBIG,
            ) => Self::Disabled,
            // In particular, never hide an I/O error behind a later sync.
            Err(_) => return Err(Error::Unknown),
        };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{Fault, Log, MAGIC};
    use std::fs;

    #[test]
    fn bounded_windows_and_allocation_failures() -> Result<()> {
        let mut space = Reservation::default();
        space.ensure(8, 24, |start, size| {
            assert_eq!((start, size), (8, SEGMENT - 8));
            Ok(())
        })?;
        space.ensure(32, SEGMENT as usize - 32, |_, _| unreachable!())?;
        space.ensure(SEGMENT, SEGMENT as usize + 1, |start, size| {
            assert_eq!((start, size), (SEGMENT, 2 * SEGMENT));
            Ok(())
        })?;
        for error in [Errno::NOTSUP, Errno::NOSPC, Errno::DQUOT] {
            let mut space = Reservation::default();
            space.ensure(8, 42, |_, _| Err(error))?;
            space.ensure(50, 42, |_, _| unreachable!())?;
        }
        assert!(matches!(
            Reservation::default().ensure(8, 42, |_, _| Err(Errno::IO)),
            Err(Error::Unknown)
        ));
        Ok(())
    }

    #[test]
    fn reservation_is_invisible_across_crash_repair_and_rotation() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("store");
        let wal = path.join("pulse.wal");
        let mut log = Log::open(&path, true)?;
        log.space.prepare(&log.wal, log.bytes, 1)?;
        assert_eq!(fs::read(&wal)?, MAGIC);
        let payload = "x".repeat(SEGMENT as usize - 20);
        let mut expected = MAGIC.to_vec();
        Log::encode_into(&mut expected, 1, &payload)?;
        log.commit(&payload)?;
        assert_eq!(fs::read(&wal)?, expected);
        let mut partial = Vec::new();
        Log::encode_into(&mut partial, 2, &"lost")?;
        partial.pop();
        log.fault = Some(Fault::PartialFrame);
        assert!(log.commit(&"lost").is_err());
        assert!(log.poisoned);
        drop(log);
        assert_eq!(fs::read(&wal)?, [expected.as_slice(), &partial].concat());
        assert!(
            Log::access(&path, false, true)?
                .replay(|_: String, _| Ok(()))
                .is_err()
        );
        let mut log = Log::open(&path, false)?;
        log.replay(|value: String, seq| {
            assert_eq!(seq, 1);
            assert_eq!(value, payload);
            Ok(())
        })?;
        assert_eq!(fs::read(&wal)?, expected);
        log.commit(&"next")?;
        Log::encode_into(&mut expected, 2, &"next")?;
        assert_eq!(fs::read(&wal)?, expected);
        let mut next = File::create(path.join("next.wal"))?;
        std::io::Write::write_all(&mut next, MAGIC)?;
        log.activate(next, 2)?;
        assert!(matches!(log.space, Reservation::Empty));
        log.commit(&"rotated")?;
        let mut rotated = MAGIC.to_vec();
        Log::encode_into(&mut rotated, 3, &"rotated")?;
        assert_eq!(fs::read(path.join("next.wal"))?, rotated);
        Ok(())
    }
}
