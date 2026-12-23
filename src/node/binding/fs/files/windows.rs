//! File system calls of Windows.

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

pub(in crate::node::binding::fs) fn read_at(file: &File, target: &mut [u8], position: u64) -> io::Result<usize> {
    file.seek_read(target, position)
}

pub(in crate::node::binding::fs) fn write_at(file: &File, data: &[u8], position: u64) -> io::Result<usize> {
    file.seek_write(data, position)
}

pub(in crate::node::binding::fs) fn open(path: &Path, flags: i32, _mode: u32) -> io::Result<i32> {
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

pub(in crate::node::binding::fs) fn close(fd: i32) -> io::Result<()> {
    FILES.lock().unwrap_or_else(PoisonError::into_inner).remove(&fd).map(|_| ()).ok_or_else(bad_descriptor)
}

pub(in crate::node::binding::fs) fn access(path: &Path, mode: i32) -> io::Result<()> {
    const WRITE: i32 = 2;
    let metadata = fs::metadata(path)?;
    if mode & WRITE != 0 && metadata.is_file() && metadata.permissions().readonly() {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    Ok(())
}

pub(in crate::node::binding::fs) fn make_directory(path: &Path, _mode: u32) -> io::Result<()> {
    fs::create_dir(path)
}

pub(in crate::node::binding::fs) fn make_temporary(template: &OsStr) -> io::Result<OsString> {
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

pub(in crate::node::binding::fs) fn symlink(target: &Path, path: &Path, flags: i32) -> io::Result<()> {
    if flags == 0 {
        symlink_file(target, path)
    } else {
        symlink_dir(target, path)
    }
}

pub(in crate::node::binding::fs) fn with_mode(mut permissions: fs::Permissions, mode: u32) -> fs::Permissions {
    // Windows only has a read-only flag.
    permissions.set_readonly(mode & 0o200 == 0);
    permissions
}

pub(in crate::node::binding::fs) fn change_owner(_: &Path, _: u32, _: u32, _: bool) -> io::Result<()> {
    Ok(())
}

pub(in crate::node::binding::fs) fn change_descriptor_owner(_: i32, _: u32, _: u32) -> io::Result<()> {
    Ok(())
}

pub(in crate::node::binding::fs) fn file_system(_: &Path) -> io::Result<[u64; 8]> {
    Err(io::Error::from(io::ErrorKind::Unsupported))
}

/// The numbers of a file in the order of Node's `Stats`.
pub(in crate::node::binding::fs) fn stats(metadata: &fs::Metadata) -> [i64; 18] {
    let time = |time: io::Result<std::time::SystemTime>| {
        let time = time.ok().and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok()).unwrap_or_default();
        [time.as_secs().cast_signed(), i64::from(time.subsec_nanos())]
    };
    let kind = if metadata.is_symlink() {
        0o120_000
    } else if metadata.is_dir() {
        0o040_000
    } else {
        0o100_000
    };
    let mode = kind | if metadata.permissions().readonly() { 0o444 } else { 0o666 };
    let (accessed, modified) = (time(metadata.accessed()), time(metadata.modified()));
    let created = time(metadata.created());
    let size = metadata.len();
    [
        0,
        mode,
        1,
        0,
        0,
        0,
        4096,
        0,
        size.cast_signed(),
        size.div_ceil(512).cast_signed(),
        accessed[0],
        accessed[1],
        modified[0],
        modified[1],
        modified[0],
        modified[1],
        created[0],
        created[1],
    ]
}

pub(super) fn special_type(_: fs::FileType) -> Option<i32> {
    None
}
