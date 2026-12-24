//! Atomic persistence for shell-owned state files.

use std::{
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

pub(crate) fn home_directory() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
}

pub(crate) fn shell_directory() -> Option<PathBuf> {
    Some(home_directory()?.join(".mongodb").join("mongo-sh"))
}

pub(crate) fn legacy_directory() -> Option<PathBuf> {
    Some(home_directory()?.join(".mongodb").join("mongosh"))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Permissions {
    Preserve,
    Private,
}

#[cfg(unix)]
fn is_null_device(metadata: &Metadata) -> bool {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    metadata.file_type().is_char_device()
        && fs::metadata("/dev/null")
            .is_ok_and(|null| null.file_type().is_char_device() && metadata.rdev() == null.rdev())
}

#[cfg(not(unix))]
fn is_null_device(_: &Metadata) -> bool {
    false
}

/// Let nobody else read a file that these options create.
fn private(options: &mut OpenOptions) -> &mut OpenOptions {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
}

/// Let nobody else read a file that exists already.
#[cfg(unix)]
fn make_private(file: &File) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    file.set_permissions(fs::Permissions::from_mode(0o600))
}

/// Windows keeps the access rules of the folder, which is the user's own.
#[cfg(not(unix))]
#[allow(clippy::unnecessary_wraps)]
fn make_private(_: &File) -> io::Result<()> {
    Ok(())
}

/// Create a file that only the user can read.
pub(crate) fn create_private(path: &Path) -> io::Result<File> {
    private(OpenOptions::new().write(true).create_new(true)).open(path)
}

fn open_state_file(path: &Path, options: &mut OpenOptions, allow_null: bool) -> io::Result<File> {
    // Opening a FIFO can block before the handle is available for inspection.
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if metadata.is_file() || (allow_null && is_null_device(&metadata)) {
        Ok(file)
    } else if metadata.is_dir() {
        Err(io::ErrorKind::IsADirectory.into())
    } else {
        Err(io::Error::new(io::ErrorKind::InvalidInput, "expected a regular file"))
    }
}

pub(crate) fn open_read(path: &Path) -> io::Result<File> {
    open_state_file(path, OpenOptions::new().read(true), true)
}

pub(crate) fn read_to_string(path: &Path) -> io::Result<String> {
    let mut contents = Vec::new();
    open_read(path)?.read_to_end(&mut contents)?;
    Ok(crate::js::text::from_utf8_lossy(contents))
}

pub(crate) fn lock(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    let file = open_state_file(path, private(&mut options), false)?;
    file.lock()?;
    Ok(file)
}

/// Write through a symlink to a regular file or to the null device.
fn write_through_link(path: &Path, contents: &[u8], policy: Permissions) -> io::Result<()> {
    // Validate the open handle before truncating a regular destination.
    let mut file = open_state_file(path, OpenOptions::new().write(true).create(true).truncate(false), true)?;
    if file.metadata()?.is_file() {
        if policy == Permissions::Private {
            make_private(&file)?;
        }
        file.set_len(0)?;
    }
    file.write_all(contents)
}

/// Create a new file next to `path`.
fn create_temporary(path: &Path, policy: Permissions) -> io::Result<(PathBuf, File)> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);

    loop {
        let index = NEXT.fetch_add(1, Ordering::Relaxed);
        let temporary = path.with_extension(format!("{}.{index}.tmp", std::process::id()));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        if policy == Permissions::Private {
            private(&mut options);
        }
        match options.open(&temporary) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            result => return result.map(|file| (temporary, file)),
        }
    }
}

/// Replace the whole contents of a file at once. The last writer wins.
pub(crate) fn replace(path: &Path, contents: &[u8], policy: Permissions) -> io::Result<()> {
    let permissions = match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => return Err(io::ErrorKind::IsADirectory.into()),
        Ok(metadata) if metadata.is_symlink() => return write_through_link(path, contents, policy),
        Ok(_) => Some(open_state_file(path, OpenOptions::new().write(true), false)?.metadata()?.permissions()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let (temporary, mut file) = create_temporary(path, policy)?;
    let result = (|| {
        if let Some(permissions) = permissions.filter(|_| policy == Permissions::Preserve) {
            file.set_permissions(permissions)?;
        }
        file.write_all(contents)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}
