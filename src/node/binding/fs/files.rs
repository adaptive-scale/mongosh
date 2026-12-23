//! File descriptors and the calls that differ between platforms.

use std::{
    ffi::{OsStr, OsString},
    fs::{self, File, FileTimes},
    io::{self, IsTerminal, Read, Write},
    path::Path,
    time::{Duration, UNIX_EPOCH},
};

use crate::js::number::to_u64;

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

pub(super) fn write_all(fd: i32, data: &[u8]) -> io::Result<()> {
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

#[cfg(unix)]
mod platform {
    use std::{
        ffi::CString,
        mem::{ManuallyDrop, MaybeUninit},
        os::{
            fd::FromRawFd,
            unix::{
                ffi::{OsStrExt, OsStringExt},
                fs::{DirBuilderExt, FileExt, PermissionsExt},
            },
        },
    };

    use super::{fs, io, retry, File, OsStr, OsString, Path};

    fn c_path(path: &OsStr) -> io::Result<CString> {
        CString::new(path.as_bytes()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))
    }

    fn check(status: libc::c_int) -> io::Result<libc::c_int> {
        if status < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(status)
        }
    }

    /// Use a descriptor that the script owns. It stays open afterwards.
    pub(in crate::node::binding) fn with<T>(fd: i32, call: impl FnOnce(&File) -> io::Result<T>) -> io::Result<T> {
        if fd < 0 {
            return Err(io::Error::from_raw_os_error(libc::EBADF));
        }
        // SAFETY: `ManuallyDrop` keeps this temporary owner from closing the
        // descriptor. The kernel reports a number that is not open.
        let file = ManuallyDrop::new(unsafe { File::from_raw_fd(fd) });
        call(&file)
    }

    pub(super) fn read_at(file: &File, target: &mut [u8], position: u64) -> io::Result<usize> {
        file.read_at(target, position)
    }

    pub(super) fn write_at(file: &File, data: &[u8], position: u64) -> io::Result<usize> {
        file.write_at(data, position)
    }

    pub(in super::super) fn open(path: &Path, flags: i32, mode: u32) -> io::Result<i32> {
        let path = c_path(path.as_os_str())?;
        // SAFETY: the path is a live C string and the call returns a new descriptor.
        retry(|| check(unsafe { libc::open(path.as_ptr(), flags | libc::O_CLOEXEC, mode as libc::c_uint) }))
    }

    pub(in super::super) fn close(fd: i32) -> io::Result<()> {
        // SAFETY: the script owns the descriptor. Closing a wrong number reports EBADF.
        check(unsafe { libc::close(fd) }).map(|_| ())
    }

    pub(in super::super) fn access(path: &Path, mode: i32) -> io::Result<()> {
        let path = c_path(path.as_os_str())?;
        // SAFETY: the path is a C string that outlives the call.
        check(unsafe { libc::access(path.as_ptr(), mode) }).map(|_| ())
    }

    pub(in super::super) fn make_directory(path: &Path, mode: u32) -> io::Result<()> {
        fs::DirBuilder::new().mode(mode).create(path)
    }

    /// Create a directory from a template that ends in `XXXXXX`.
    pub(in super::super) fn make_temporary(template: &OsStr) -> io::Result<OsString> {
        let mut template = c_path(template)?.into_bytes_with_nul();
        // SAFETY: the call replaces the letters in this buffer and keeps its length.
        if unsafe { libc::mkdtemp(template.as_mut_ptr().cast()) }.is_null() {
            return Err(io::Error::last_os_error());
        }
        template.pop();
        Ok(OsString::from_vec(template))
    }

    pub(in super::super) fn symlink(target: &Path, path: &Path, _flags: i32) -> io::Result<()> {
        std::os::unix::fs::symlink(target, path)
    }

    pub(super) fn with_mode(_: fs::Permissions, mode: u32) -> fs::Permissions {
        fs::Permissions::from_mode(mode)
    }

    pub(in super::super) fn change_owner(path: &Path, user: u32, group: u32, follow: bool) -> io::Result<()> {
        // The highest number leaves an owner unchanged, as in the system call.
        let change = if follow { std::os::unix::fs::chown } else { std::os::unix::fs::lchown };
        change(path, Some(user), Some(group))
    }

    pub(in super::super) fn change_descriptor_owner(fd: i32, user: u32, group: u32) -> io::Result<()> {
        with(fd, |file| std::os::unix::fs::fchown(file, Some(user), Some(group)))
    }

    /// The type, block sizes and counts of blocks and files of a file system.
    #[allow(clippy::cast_sign_loss, clippy::unnecessary_cast, reason = "the types differ between systems")]
    pub(in super::super) fn file_system(path: &Path) -> io::Result<[u64; 8]> {
        let path = c_path(path.as_os_str())?;
        let mut output = MaybeUninit::<libc::statfs>::uninit();
        // SAFETY: the path is a C string, and the call only writes to the structure.
        check(unsafe { libc::statfs(path.as_ptr(), output.as_mut_ptr()) })?;
        // SAFETY: the call filled in the structure, because it succeeded.
        let output = unsafe { output.assume_init() };
        #[cfg(target_os = "linux")]
        let fragment = output.f_frsize as u64;
        #[cfg(not(target_os = "linux"))]
        let fragment = u64::from(output.f_bsize);
        Ok([
            output.f_type as u64,
            output.f_bsize as u64,
            fragment,
            output.f_blocks as u64,
            output.f_bfree as u64,
            output.f_bavail as u64,
            output.f_files as u64,
            output.f_ffree as u64,
        ])
    }
}

#[cfg(windows)]
mod platform {
    use std::{
        collections::BTreeMap,
        os::windows::fs::{symlink_dir, symlink_file, FileExt},
        sync::{Arc, Mutex, PoisonError},
    };

    use super::{fs, io, File, OsStr, OsString, Path};

    /// Windows has handles instead of small numbers, so the numbers are ours.
    static FILES: Mutex<BTreeMap<i32, Arc<File>>> = Mutex::new(BTreeMap::new());

    fn bad_descriptor() -> io::Error {
        // The closest error kind that maps to a libuv code.
        io::Error::from(io::ErrorKind::InvalidInput)
    }

    pub(in crate::node::binding) fn with<T>(fd: i32, call: impl FnOnce(&File) -> io::Result<T>) -> io::Result<T> {
        use std::{
            mem::ManuallyDrop,
            os::windows::io::{AsRawHandle, FromRawHandle},
        };
        let standard = match fd {
            0 => Some(io::stdin().as_raw_handle()),
            1 => Some(io::stdout().as_raw_handle()),
            2 => Some(io::stderr().as_raw_handle()),
            _ => None,
        };
        if let Some(handle) = standard {
            // SAFETY: `ManuallyDrop` keeps the process's own handle open.
            let file = ManuallyDrop::new(unsafe { File::from_raw_handle(handle) });
            return call(&file);
        }
        let file = FILES.lock().unwrap_or_else(PoisonError::into_inner).get(&fd).cloned();
        call(&*file.ok_or_else(bad_descriptor)?)
    }

    pub(super) fn read_at(file: &File, target: &mut [u8], position: u64) -> io::Result<usize> {
        file.seek_read(target, position)
    }

    pub(super) fn write_at(file: &File, data: &[u8], position: u64) -> io::Result<usize> {
        file.seek_write(data, position)
    }

    pub(in super::super) fn open(path: &Path, flags: i32, _mode: u32) -> io::Result<i32> {
        const WRITE_ONLY: i32 = 1;
        const READ_WRITE: i32 = 2;
        const APPEND: i32 = 8;
        const CREATE: i32 = 0x100;
        const TRUNCATE: i32 = 0x200;
        const EXCLUSIVE: i32 = 0x400;
        let writes = flags & (WRITE_ONLY | READ_WRITE) != 0;
        let file = fs::OpenOptions::new()
            .read(flags & WRITE_ONLY == 0)
            .write(writes && flags & APPEND == 0)
            .append(flags & APPEND != 0)
            .create(flags & CREATE != 0)
            .create_new(flags & CREATE != 0 && flags & EXCLUSIVE != 0)
            .truncate(flags & TRUNCATE != 0)
            .open(path)?;
        let mut files = FILES.lock().unwrap_or_else(PoisonError::into_inner);
        let fd = (3..).find(|fd| !files.contains_key(fd)).ok_or_else(bad_descriptor)?;
        files.insert(fd, Arc::new(file));
        Ok(fd)
    }

    pub(in super::super) fn close(fd: i32) -> io::Result<()> {
        FILES.lock().unwrap_or_else(PoisonError::into_inner).remove(&fd).map(|_| ()).ok_or_else(bad_descriptor)
    }

    pub(in super::super) fn access(path: &Path, mode: i32) -> io::Result<()> {
        const WRITE: i32 = 2;
        let metadata = fs::metadata(path)?;
        if mode & WRITE != 0 && metadata.is_file() && metadata.permissions().readonly() {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        Ok(())
    }

    pub(in super::super) fn make_directory(path: &Path, _mode: u32) -> io::Result<()> {
        fs::create_dir(path)
    }

    pub(in super::super) fn make_temporary(template: &OsStr) -> io::Result<OsString> {
        let template = template.to_string_lossy();
        let prefix = template.strip_suffix("XXXXXX").unwrap_or(&template);
        loop {
            let mut random = [0u8; 3];
            ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut random)
                .map_err(|_| io::Error::from(io::ErrorKind::Other))?;
            let path = OsString::from(format!("{prefix}{}", hex::encode(random)));
            match fs::create_dir(&path) {
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                result => return result.map(|()| path),
            }
        }
    }

    pub(in super::super) fn symlink(target: &Path, path: &Path, flags: i32) -> io::Result<()> {
        if flags == 0 {
            symlink_file(target, path)
        } else {
            symlink_dir(target, path)
        }
    }

    pub(super) fn with_mode(mut permissions: fs::Permissions, mode: u32) -> fs::Permissions {
        // Windows only has a read-only flag.
        permissions.set_readonly(mode & 0o200 == 0);
        permissions
    }

    pub(in super::super) fn change_owner(_: &Path, _: u32, _: u32, _: bool) -> io::Result<()> {
        Ok(())
    }

    pub(in super::super) fn change_descriptor_owner(_: i32, _: u32, _: u32) -> io::Result<()> {
        Ok(())
    }

    pub(in super::super) fn file_system(_: &Path) -> io::Result<[u64; 8]> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }
}

pub(in crate::node::binding) use platform::*;
