//! File system calls of Unix.

use std::{
    ffi::CString,
    mem::{ManuallyDrop, MaybeUninit},
    os::{
        fd::FromRawFd,
        unix::{
            ffi::{OsStrExt, OsStringExt},
            fs::{DirBuilderExt, FileExt, FileTypeExt, MetadataExt, PermissionsExt},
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

pub(in crate::node::binding::fs) fn read_at(file: &File, target: &mut [u8], position: u64) -> io::Result<usize> {
    file.read_at(target, position)
}

pub(in crate::node::binding::fs) fn write_at(file: &File, data: &[u8], position: u64) -> io::Result<usize> {
    file.write_at(data, position)
}

pub(in crate::node::binding::fs) fn open(path: &Path, flags: i32, mode: u32) -> io::Result<i32> {
    let path = c_path(path.as_os_str())?;
    // SAFETY: the path is a live C string and the call returns a new descriptor.
    retry(|| check(unsafe { libc::open(path.as_ptr(), flags | libc::O_CLOEXEC, mode as libc::c_uint) }))
}

pub(in crate::node::binding::fs) fn close(fd: i32) -> io::Result<()> {
    // SAFETY: the script owns the descriptor. Closing a wrong number reports EBADF.
    check(unsafe { libc::close(fd) }).map(|_| ())
}

pub(in crate::node::binding::fs) fn access(path: &Path, mode: i32) -> io::Result<()> {
    let path = c_path(path.as_os_str())?;
    // SAFETY: the path is a C string that outlives the call.
    check(unsafe { libc::access(path.as_ptr(), mode) }).map(|_| ())
}

pub(in crate::node::binding::fs) fn make_directory(path: &Path, mode: u32) -> io::Result<()> {
    fs::DirBuilder::new().mode(mode).create(path)
}

/// Create a directory from a template that ends in `XXXXXX`.
pub(in crate::node::binding::fs) fn make_temporary(template: &OsStr) -> io::Result<OsString> {
    let mut template = c_path(template)?.into_bytes_with_nul();
    // SAFETY: the call replaces the letters in this buffer and keeps its length.
    if unsafe { libc::mkdtemp(template.as_mut_ptr().cast()) }.is_null() {
        return Err(io::Error::last_os_error());
    }
    template.pop();
    Ok(OsString::from_vec(template))
}

pub(in crate::node::binding::fs) fn symlink(target: &Path, path: &Path, _flags: i32) -> io::Result<()> {
    std::os::unix::fs::symlink(target, path)
}

pub(in crate::node::binding::fs) fn with_mode(_: fs::Permissions, mode: u32) -> fs::Permissions {
    fs::Permissions::from_mode(mode)
}

pub(in crate::node::binding::fs) fn change_owner(path: &Path, user: u32, group: u32, follow: bool) -> io::Result<()> {
    // The highest number leaves an owner unchanged, as in the system call.
    let change = if follow { std::os::unix::fs::chown } else { std::os::unix::fs::lchown };
    change(path, Some(user), Some(group))
}

pub(in crate::node::binding::fs) fn change_descriptor_owner(fd: i32, user: u32, group: u32) -> io::Result<()> {
    with(fd, |file| std::os::unix::fs::fchown(file, Some(user), Some(group)))
}

/// The type, block sizes and counts of blocks and files of a file system.
#[allow(clippy::cast_sign_loss, clippy::unnecessary_cast, reason = "the types differ between systems")]
pub(in crate::node::binding::fs) fn file_system(path: &Path) -> io::Result<[u64; 8]> {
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

/// The numbers of a file in the order of Node's `Stats`.
pub(in crate::node::binding::fs) fn stats(metadata: &fs::Metadata) -> [i64; 18] {
    let changed = (metadata.ctime(), metadata.ctime_nsec());
    // Some file systems do not record when a file was created.
    let created = metadata
        .created()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(changed, |time| (time.as_secs().cast_signed(), i64::from(time.subsec_nanos())));
    [
        metadata.dev().cast_signed(),
        i64::from(metadata.mode()),
        metadata.nlink().cast_signed(),
        i64::from(metadata.uid()),
        i64::from(metadata.gid()),
        metadata.rdev().cast_signed(),
        metadata.blksize().cast_signed(),
        metadata.ino().cast_signed(),
        metadata.size().cast_signed(),
        metadata.blocks().cast_signed(),
        metadata.atime(),
        metadata.atime_nsec(),
        metadata.mtime(),
        metadata.mtime_nsec(),
        changed.0,
        changed.1,
        created.0,
        created.1,
    ]
}

/// libuv's number for the types that only Unix has.
pub(super) fn special_type(kind: fs::FileType) -> Option<i32> {
    let types = [(kind.is_fifo(), 4), (kind.is_socket(), 5), (kind.is_char_device(), 6), (kind.is_block_device(), 7)];
    types.into_iter().find(|(matches, _)| *matches).map(|(_, number)| number)
}
