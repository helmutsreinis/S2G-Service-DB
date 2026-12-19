//! Windows publication primitives. Keep the engine free of unsafe code.
#![cfg(windows)]
#![deny(unsafe_op_in_unsafe_fn)]

use std::{
    fs::OpenOptions,
    io,
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt},
    path::Path,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_BACKUP_SEMANTICS, MOVEFILE_WRITE_THROUGH, MoveFileExW,
};

/// Request a directory flush under the caller's access rights. Never turn
/// an unsupported flush or an access failure into a successful barrier.
pub fn sync_dir(path: &Path) -> io::Result<()> {
    let dir = OpenOptions::new()
        .write(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    if !dir.metadata()?.is_dir() {
        return Err(io::ErrorKind::NotADirectory.into());
    }
    dir.sync_all()
}

fn wide(path: &Path) -> io::Result<Vec<u16>> {
    let mut name: Vec<_> = path.as_os_str().encode_wide().collect();
    if name.contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    name.push(0);
    Ok(name)
}

/// Publish without replacement or cross-volume copying. Preserve the OS
/// error so a caller can distinguish a collision from an uncertain result.
pub fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    let from = wide(from)?;
    let to = wide(to)?;
    // SAFETY: Both buffers are NUL-terminated UTF-16 paths without interior
    // NULs. MoveFileExW reads them synchronously and retains neither pointer.
    let ok = unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_embedded_nuls_before_the_system_call() {
        let invalid = Path::new("invalid\0tail");
        let valid = Path::new("test");
        for (src, dst) in [(valid, invalid), (invalid, valid)] {
            assert_eq!(
                rename_new(src, dst).unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
        }
    }
}
