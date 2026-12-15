//! Win32 operations that have no equivalent in the standard library.
#![allow(unsafe_code)]

use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Component, Path, Prefix};

use windows_sys::Win32::Foundation::{ERROR_INVALID_PARAMETER, WAIT_OBJECT_0};
use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW};
use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};

pub(super) fn process_gone(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    // SAFETY: OpenProcess takes scalars. On success it returns an owned handle.
    let raw = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    if raw.is_null() {
        // Access denied (e.g. a system process) does not mean the PID is gone.
        return io::Error::last_os_error().raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32);
    }
    // SAFETY: the non-null handle returned by OpenProcess is ours to close once.
    let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
    // SAFETY: this is a live process handle with SYNCHRONIZE access. Zero does not block.
    unsafe { WaitForSingleObject(handle.as_raw_handle(), 0) == WAIT_OBJECT_0 }
}

fn wide(path: &Path) -> io::Result<Vec<u16>> {
    let absolute = std::path::absolute(path)?;
    let mut out = Vec::new();
    let mut body = absolute.as_os_str().encode_wide();
    if let Some(Component::Prefix(prefix)) = absolute.components().next() {
        // Extended paths avoid MAX_PATH. std::path::absolute has resolved any relative components.
        match prefix.kind() {
            Prefix::Disk(_) => out.extend(r"\\?\".encode_utf16()),
            Prefix::UNC(..) => {
                out.extend(r"\\?\UNC\".encode_utf16());
                body.next();
                body.next();
            }
            _ => {}
        }
    }
    out.extend(body);
    if out.contains(&0) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "path contains a NUL"));
    }
    out.push(0);
    Ok(out)
}

/// Same-volume move; never let Win32 fall back to copying and deleting the source.
pub(super) fn rename(from: &Path, to: &Path, replace: bool) -> io::Result<()> {
    let from = wide(from)?;
    let to = wide(to)?;
    let flags = MOVEFILE_WRITE_THROUGH | if replace { MOVEFILE_REPLACE_EXISTING } else { 0 };
    // SAFETY: the two buffers are NUL-terminated, and both outlive this call.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), flags) } == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}
