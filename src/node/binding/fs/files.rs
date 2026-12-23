//! File descriptors, and the calls that differ between platforms.

use std::{
    ffi::{OsStr, OsString},
    fs::{self, File, FileTimes},
    io::{self, IsTerminal, Read, Write},
    path::Path,
    time::{Duration, UNIX_EPOCH},
};

use crate::js::number::to_u64;

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;
#[cfg(unix)]
pub(in crate::node::binding) use unix::*;
#[cfg(windows)]
pub(in crate::node::binding) use windows::*;

/// The access and modification times from seconds since the epoch, which may
/// be negative or fractional.
pub(super) fn times(accessed: f64, modified: f64) -> io::Result<FileTimes> {
    let time = |seconds: f64| {
        let whole = seconds.floor();
        let fraction = Duration::from_nanos(to_u64((seconds - whole) * 1e9));
        let distance = Duration::from_secs(to_u64(whole.abs()));
        let start = if whole < 0.0 { UNIX_EPOCH.checked_sub(distance) } else { UNIX_EPOCH.checked_add(distance) };
        start.and_then(|start| start.checked_add(fraction)).ok_or(io::Error::from(io::ErrorKind::InvalidInput))
    };
    Ok(FileTimes::new().set_accessed(time(accessed)?).set_modified(time(modified)?))
}

/// Retry a call that a signal interrupted.
fn retry<T>(mut call: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    loop {
        match call() {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            result => return result,
        }
    }
}

pub(super) fn read(fd: i32, target: &mut [u8], position: Option<u64>) -> io::Result<usize> {
    with(fd, |mut file| {
        retry(|| match position {
            Some(position) => read_at(file, target, position),
            None => file.read(target),
        })
    })
}

pub(super) fn write(fd: i32, data: &[u8], position: Option<u64>) -> io::Result<usize> {
    with(fd, |mut file| {
        retry(|| match position {
            Some(position) => write_at(file, data, position),
            None => file.write(data),
        })
    })
}

pub(super) fn read_all(fd: i32) -> io::Result<Vec<u8>> {
    with(fd, |mut file| {
        let mut data = Vec::new();
        file.read_to_end(&mut data)?;
        Ok(data)
    })
}

pub(in crate::node::binding) fn write_all(fd: i32, data: &[u8]) -> io::Result<()> {
    with(fd, |mut file| file.write_all(data))
}

pub(super) fn change_mode(path: &Path, mode: u32) -> io::Result<()> {
    fs::set_permissions(path, with_mode(fs::metadata(path)?.permissions(), mode))
}

pub(super) fn change_descriptor_mode(fd: i32, mode: u32) -> io::Result<()> {
    with(fd, |file| file.set_permissions(with_mode(file.metadata()?.permissions(), mode)))
}

pub(in crate::node) fn is_terminal(fd: i32) -> bool {
    with(fd, |file| Ok(file.is_terminal())).unwrap_or(false)
}

/// libuv's number for the type of a directory entry.
pub(super) fn entry_type(kind: io::Result<fs::FileType>) -> i32 {
    match kind {
        Ok(kind) if kind.is_file() => 1,
        Ok(kind) if kind.is_dir() => 2,
        Ok(kind) if kind.is_symlink() => 3,
        Ok(kind) => special_type(kind).unwrap_or_default(),
        Err(_) => 0,
    }
}
