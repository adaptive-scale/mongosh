//! What each file system operation does.

use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
};

use rquickjs::Result;

use super::{
    arguments::{Argument, Arguments, Contents, MustExist, Part, Parts, Position, Room, Rooms, Source, Text},
    failure::{During, Failure},
    files,
    output::Output,
};
use crate::node::{encoding::Encoding, errno};

type Attempt<T> = std::result::Result<T, Failure>;
pub(super) type Outcome = Attempt<Output>;
pub(super) type Work = Box<dyn FnOnce() -> Outcome + Send>;

pub(super) struct Operation {
    pub(super) name: &'static str,
    /// The position of the callback in the arguments. Without one, the
    /// operation runs right away.
    pub(super) request: usize,
    /// Reads the arguments. The result needs no JavaScript.
    pub(super) prepare: fn(&mut Arguments<'_, '_>) -> Result<Work>,
}

/// Declare operations by their arguments, in the order of Node's calls. The
/// callback follows them, and in some calls one more argument after that.
macro_rules! operations {
    ($($name:ident($($argument:ident: $type:ty),+ $(; $last:ident: $last_type:ty)?) => $run:expr;)+) => {
        pub(super) const OPERATIONS: &[Operation] = &[$(Operation {
            name: stringify!($name),
            request: 0 $(+ <$type as Argument>::COUNT)+,
            prepare: |arguments| {
                $(let $argument = arguments.read::<$type>()?;)+
                $(
                    arguments.value();
                    let $last = arguments.read::<$last_type>()?;
                )?
                Ok(Box::new(move || $run.map(Output::from)))
            },
        }),+];
    };
}

operations! {
    access(path: PathBuf, mode: i32) => files::access(&path, mode).on("access", &path);
    existsSync(path: PathBuf) => Ok(path.exists());
    internalModuleStat(path: PathBuf) => Ok(match fs::metadata(path) {
        Ok(metadata) => metadata.is_dir().into(),
        Err(error) => errno::of(&error),
    });

    open(path: PathBuf, flags: i32, mode: u32) => files::open(&path, flags, mode).on("open", &path);
    close(fd: i32) => files::close(fd).during("close");
    read(fd: i32, room: Room, at: Position) => read(fd, room.0, at.0);
    readBuffers(fd: i32, rooms: Rooms, at: Position) => read(fd, rooms.0, at.0);
    writeBuffer(fd: i32, data: Part, at: Position) => files::write(fd, &data.0, at.0).during("write");
    writeBuffers(fd: i32, data: Parts, at: Position) => files::write(fd, &data.0, at.0).during("write");
    writeString(fd: i32, text: Text) => files::write(fd, &text.data, text.position).during("write");
    readFileUtf8(source: Source, flags: i32) => read_text(&source, flags);
    writeFileUtf8(target: Source, data: Contents, flags: i32, mode: u32) => write_all(&target, &data.0, flags, mode);
    ftruncate(fd: i32, length: u64) => files::with(fd, |file| file.set_len(length)).during("ftruncate");
    fsync(fd: i32) => files::with(fd, File::sync_all).during("fsync");
    fdatasync(fd: i32) => files::with(fd, File::sync_data).during("fdatasync");

    rename(from: PathBuf, to: PathBuf) => fs::rename(&from, &to).between("rename", &from, &to);
    copyFile(from: PathBuf, to: PathBuf, mode: i32) => copy_file(&from, &to, mode);
    link(from: PathBuf, to: PathBuf) => fs::hard_link(&from, &to).between("link", &from, &to);
    symlink(target: PathBuf, path: PathBuf, flags: i32) =>
        files::symlink(&target, &path, flags).between("symlink", &target, &path);
    readlink(path: PathBuf, encoding: Encoding) =>
        fs::read_link(&path).on("readlink", &path).map(|target| Output::Name(target.into(), encoding));
    realpath(path: PathBuf, encoding: Encoding) =>
        fs::canonicalize(&path).on("realpath", &path).map(|target| Output::Name(target.into(), encoding));
    unlink(path: PathBuf) => fs::remove_file(&path).on("unlink", &path);
    rmdir(path: PathBuf) => fs::remove_dir(&path).on("rmdir", &path);
    rmSync(path: PathBuf, retries: u32, recursive: bool, delay: u32) => remove(&path, retries, recursive, delay);

    mkdir(path: PathBuf, mode: u32, recursive: bool) => make_directory(&path, mode, recursive);
    mkdtemp(prefix: PathBuf, encoding: Encoding) => make_temporary(prefix, encoding);
    readdir(path: PathBuf, encoding: Encoding, types: bool) => read_directory(&path, encoding, types, "scandir");
    opendir(path: PathBuf, encoding: Encoding) => read_directory(&path, encoding, true, "opendir");

    stat(path: PathBuf, big: bool; must_exist: MustExist) =>
        stats(fs::metadata(&path), "stat", &path, big, &must_exist);
    lstat(path: PathBuf, big: bool; must_exist: MustExist) =>
        stats(fs::symlink_metadata(&path), "lstat", &path, big, &must_exist);
    fstat(fd: i32, big: bool; quiet: bool) => match files::with(fd, File::metadata) {
        Err(_) if quiet => Ok(Output::Nothing),
        metadata => metadata.during("fstat").map(|metadata| stats_output(&metadata, big)),
    };
    statfs(path: PathBuf, big: bool) => files::file_system(&path)
        .on("statfs", &path)
        .map(|numbers| Output::Numbers(numbers.map(u64::cast_signed).into(), big));

    chmod(path: PathBuf, mode: u32) => files::change_mode(&path, mode).on("chmod", &path);
    fchmod(fd: i32, mode: u32) => files::change_descriptor_mode(fd, mode).during("fchmod");
    chown(path: PathBuf, user: u32, group: u32) => files::change_owner(&path, user, group, true).on("chown", &path);
    lchown(path: PathBuf, user: u32, group: u32) => files::change_owner(&path, user, group, false).on("lchown", &path);
    fchown(fd: i32, user: u32, group: u32) => files::change_descriptor_owner(fd, user, group).during("fchown");
    utimes(path: PathBuf, accessed: f64, modified: f64) =>
        files::times(accessed, modified).and_then(|times| fs::set_times(&path, times)).on("utime", &path);
    lutimes(path: PathBuf, accessed: f64, modified: f64) =>
        files::times(accessed, modified).and_then(|times| fs::set_times_nofollow(&path, times)).on("lutime", &path);
    futimes(fd: i32, accessed: f64, modified: f64) =>
        files::with(fd, |file| file.set_times(files::times(accessed, modified)?)).during("futime");
}

fn read(fd: i32, length: usize, position: Option<u64>) -> Outcome {
    let mut data = vec![0; length];
    let count = files::read(fd, &mut data, position).during("read")?;
    data.truncate(count);
    Ok(Output::Read(data))
}

/// Use a descriptor, which is closed afterwards when it comes from a path.
fn with_source<T>(source: &Source, flags: i32, mode: u32, run: impl FnOnce(i32) -> Attempt<T>) -> Attempt<T> {
    match source {
        Source::Descriptor(fd) => run(*fd),
        Source::Path(path) => {
            let fd = files::open(path, flags, mode).on("open", path)?;
            let result = run(fd);
            let _ = files::close(fd);
            result
        }
    }
}

fn read_text(source: &Source, flags: i32) -> Outcome {
    let data = with_source(source, flags, 0o666, |fd| files::read_all(fd).during("read"))?;
    let text = String::from_utf8(data);
    Ok(Output::Text(text.unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned())))
}

fn write_all(target: &Source, data: &[u8], flags: i32, mode: u32) -> Attempt<()> {
    with_source(target, flags, mode, |fd| files::write_all(fd, data).during("write"))
}

fn stats_output(metadata: &fs::Metadata, big: bool) -> Output {
    Output::Numbers(files::stats(metadata).into(), big)
}

fn stats(
    metadata: io::Result<fs::Metadata>,
    syscall: &'static str,
    path: &Path,
    big: bool,
    must_exist: &MustExist,
) -> Outcome {
    match metadata {
        Err(error)
            if !must_exist.0 && matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) =>
        {
            Ok(Output::Nothing)
        }
        metadata => metadata.on(syscall, path).map(|metadata| stats_output(&metadata, big)),
    }
}

fn make_directory(path: &Path, mode: u32, recursive: bool) -> Outcome {
    if recursive {
        return make_directories(path, mode);
    }
    files::make_directory(path, mode).on("mkdir", path).map(Output::from)
}

fn make_temporary(prefix: PathBuf, encoding: Encoding) -> Outcome {
    let mut template = prefix.into_os_string();
    template.push("XXXXXX");
    let path = files::make_temporary(&template).on("mkdtemp", Path::new(&template))?;
    Ok(Output::Name(path, encoding))
}

fn read_directory(path: &Path, encoding: Encoding, types: bool, syscall: &'static str) -> Outcome {
    let entries = fs::read_dir(path).and_then(Iterator::collect::<io::Result<Vec<_>>>);
    let mut entries: Vec<_> =
        entries.on(syscall, path)?.into_iter().map(|entry| (entry.file_name(), entry.file_type())).collect();
    entries.sort_by(|left, right| left.0.cmp(&right.0));
    let (names, kinds): (Vec<_>, Vec<_>) =
        entries.into_iter().map(|(name, kind)| (name, files::entry_type(kind))).unzip();
    Ok(Output::Names(names, types.then_some(kinds), encoding))
}

/// Create a directory and its parents. Returns the first one that was missing.
fn make_directories(path: &Path, mode: u32) -> Outcome {
    let parents = path.ancestors().filter(|parent| !parent.as_os_str().is_empty());
    let missing: Vec<_> = parents.take_while(|parent| fs::metadata(parent).is_err()).collect();
    if missing.is_empty() && !path.is_dir() {
        return Err(io::Error::from(io::ErrorKind::AlreadyExists)).on("mkdir", path);
    }
    for directory in missing.iter().rev() {
        match files::make_directory(directory, mode) {
            // Another process may have created it in the meantime.
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error).on("mkdir", path),
            _ => {}
        }
    }
    Ok(missing.last().map_or(Output::Nothing, |first| Output::Name(first.as_os_str().to_owned(), Encoding::Utf8)))
}

fn remove(path: &Path, retries: u32, recursive: bool, delay: u32) -> Attempt<()> {
    let mut attempt = 0;
    loop {
        let result = match fs::symlink_metadata(path) {
            Ok(metadata) if metadata.is_dir() && recursive => fs::remove_dir_all(path),
            Ok(metadata) if metadata.is_dir() => fs::remove_dir(path),
            Ok(_) => fs::remove_file(path),
            Err(error) => Err(error),
        };
        match result {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(_) if attempt < retries => {
                attempt += 1;
                std::thread::sleep(std::time::Duration::from_millis(u64::from(delay) * u64::from(attempt)));
            }
            Err(error) => return Err(error).on("rm", path),
        }
    }
}

fn copy_file(source: &Path, target: &Path, mode: i32) -> Attempt<()> {
    const EXCLUSIVE: i32 = 1;
    const FORCE_CLONE: i32 = 4;
    let copy = || {
        if mode & FORCE_CLONE != 0 {
            return Err(io::Error::from(io::ErrorKind::Unsupported));
        }
        // Do not empty the target before the source is known to be readable.
        let input = File::open(source)?;
        if input.metadata()?.is_dir() {
            return Err(io::Error::from(io::ErrorKind::IsADirectory));
        }
        if mode & EXCLUSIVE != 0 {
            File::create_new(target)?;
        }
        fs::copy(source, target).map(|_| ())
    };
    copy().between("copyfile", source, target)
}
