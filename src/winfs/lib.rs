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

/// Open an independent read cursor on the same file object even if the
/// directory entry has been renamed since checkpoint validation.
pub fn scan_reader(source: &std::fs::File) -> io::Result<std::fs::File> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    use windows_sys::Win32::{
        Foundation::{GENERIC_READ, INVALID_HANDLE_VALUE},
        Storage::FileSystem::{FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, ReOpenFile},
    };
    // SAFETY: The borrowed source stays open during the call. ReOpenFile
    // returns either a fresh owned handle or INVALID_HANDLE_VALUE.
    let handle = unsafe {
        ReOpenFile(
            source.as_raw_handle(),
            GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            0,
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: File takes sole ownership and closes the handle exactly once.
    Ok(unsafe { std::fs::File::from_raw_handle(handle) })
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

/// Replace a public certificate while existing readers retain their old file.
/// Never truncate the published file or follow a replacement source path.
pub fn replace_open_public_file(source: &std::fs::File, target: &Path) -> io::Result<()> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        DELETE, FILE_RENAME_INFO, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        FileRenameInfoEx, ReOpenFile, SetFileInformationByHandle,
    };
    let name = wide(&std::path::absolute(target)?)?;
    let name_bytes = (name.len() - 1) * 2;
    let size = size_of::<FILE_RENAME_INFO>() + name_bytes;
    let len = u32::try_from(size).map_err(|_| io::ErrorKind::InvalidInput)?;
    let mut buffer = vec![0usize; size.div_ceil(size_of::<usize>())];
    let info = buffer.as_mut_ptr().cast::<FILE_RENAME_INFO>();
    // SAFETY: source stays live. ReOpenFile returns a new owned handle or INVALID_HANDLE_VALUE.
    let handle = unsafe {
        ReOpenFile(
            source.as_raw_handle(),
            DELETE,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            0,
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: The new handle is owned exclusively here and closed once by File.
    let file = unsafe { std::fs::File::from_raw_handle(handle) };
    // SAFETY: The zeroed, pointer-aligned buffer holds the header plus the UTF-16
    // tail. The header includes one WCHAR for the terminator. The call is synchronous.
    let ok = unsafe {
        (*info).Anonymous.Flags = 1 | 2; // REPLACE_IF_EXISTS | POSIX_SEMANTICS
        (*info).FileNameLength = name_bytes as u32;
        std::ptr::copy_nonoverlapping(
            name.as_ptr(),
            std::ptr::addr_of_mut!((*info).FileName).cast::<u16>(),
            name.len(),
        );
        SetFileInformationByHandle(file.as_raw_handle(), FileRenameInfoEx, info.cast(), len)
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_cursor_is_independent() -> io::Result<()> {
        use std::io::{Read, Seek};
        let mut source = std::fs::File::open(std::env::current_exe()?)?;
        let mut reader = scan_reader(&source)?;
        let mut head = [0; 2];
        reader.read_exact(&mut head)?;
        assert_eq!(&head, b"MZ");
        assert_eq!(source.stream_position()?, 0);
        Ok(())
    }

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
