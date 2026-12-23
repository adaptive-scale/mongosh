//! `internalBinding('fs')`.
//!
//! Every operation reads its JavaScript arguments first and becomes a closure
//! over plain data (`Work`). The same closure serves the synchronous form and
//! the callback and promise forms, which run it on a worker thread.

use std::{
    ffi::OsString,
    fs::{self, File},
    io,
    path::{Path, PathBuf},
};

use rquickjs::{Array, Coerced, Ctx, Exception, Function, IntoJs, Object, Result, TypedArray, Value};

use super::functions;
use crate::{
    js::{
        number::{to_i32, to_i64, to_u64, to_usize, wrap_u32},
        object, Builtin,
    },
    node::{bytes, encoding::Encoding, errno},
    scheduler::pending,
};

pub(in crate::node) mod files;

/// A failed system call, before it becomes a JavaScript error.
#[derive(Debug)]
struct Failure {
    code: i32,
    syscall: &'static str,
    path: Option<PathBuf>,
    target: Option<PathBuf>,
}

type Outcome = std::result::Result<Output, Failure>;
type Work = Box<dyn FnOnce() -> Outcome + Send>;

enum Output {
    Nothing,
    Flag(bool),
    Number(f64),
    Name(OsString, Encoding),
    Text(String),
    /// Bytes for the buffers that the caller passed.
    Read(Vec<u8>),
    Stats(Box<[i64; 18]>, bool),
    FileSystem([u64; 8], bool),
    Names(Vec<OsString>, Option<Vec<i32>>, Encoding),
}

/// libuv's number for an I/O error.
pub(in crate::node) fn code_of(error: &io::Error) -> i32 {
    #[cfg(unix)]
    if let Some(code) = error.raw_os_error() {
        return -code;
    }
    use io::ErrorKind;
    let name = match error.kind() {
        ErrorKind::NotFound => "ENOENT",
        ErrorKind::PermissionDenied => "EPERM",
        ErrorKind::AlreadyExists => "EEXIST",
        ErrorKind::InvalidInput => "EINVAL",
        ErrorKind::NotADirectory => "ENOTDIR",
        ErrorKind::IsADirectory => "EISDIR",
        ErrorKind::DirectoryNotEmpty => "ENOTEMPTY",
        ErrorKind::ReadOnlyFilesystem => "EROFS",
        ErrorKind::StorageFull => "ENOSPC",
        ErrorKind::CrossesDevices => "EXDEV",
        ErrorKind::ResourceBusy => "EBUSY",
        ErrorKind::BrokenPipe => "EPIPE",
        ErrorKind::Unsupported => "ENOTSUP",
        _ => "UNKNOWN",
    };
    errno::number(name)
}

/// Add the system call and the paths to an I/O result.
trait During<T> {
    fn during(self, syscall: &'static str) -> std::result::Result<T, Failure>;
    fn on(self, syscall: &'static str, path: &Path) -> std::result::Result<T, Failure>;
    fn between(self, syscall: &'static str, path: &Path, target: &Path) -> std::result::Result<T, Failure>;
}

impl<T> During<T> for io::Result<T> {
    fn during(self, syscall: &'static str) -> std::result::Result<T, Failure> {
        self.map_err(|error| Failure { code: code_of(&error), syscall, path: None, target: None })
    }

    fn on(self, syscall: &'static str, path: &Path) -> std::result::Result<T, Failure> {
        self.during(syscall).map_err(|failure| Failure { path: Some(path.to_owned()), ..failure })
    }

    fn between(self, syscall: &'static str, path: &Path, target: &Path) -> std::result::Result<T, Failure> {
        self.on(syscall, path).map_err(|failure| Failure { target: Some(target.to_owned()), ..failure })
    }
}

/// The JavaScript arguments of one operation.
struct Arguments<'a, 'js> {
    ctx: &'a Ctx<'js>,
    values: &'a [Value<'js>],
}

impl<'js> Arguments<'_, 'js> {
    fn value(&self, index: usize) -> Value<'js> {
        crate::js::argument(self.ctx, self.values, index)
    }

    fn defined(&self, index: usize) -> Option<Value<'js>> {
        self.values.get(index).filter(|value| !crate::js::nullish(value)).cloned()
    }

    fn number(&self, index: usize) -> Result<f64> {
        Ok(self.value(index).get::<Coerced<f64>>()?.0)
    }

    fn integer(&self, index: usize) -> Result<i32> {
        Ok(to_i32(self.number(index)?))
    }

    fn unsigned(&self, index: usize) -> Result<u32> {
        Ok(wrap_u32(self.number(index)?))
    }

    fn size(&self, index: usize) -> Result<usize> {
        Ok(to_usize(self.number(index)?))
    }

    fn flag(&self, index: usize) -> bool {
        self.values.get(index).and_then(Value::as_bool).unwrap_or_default()
    }

    /// A file position. Null, undefined and negative numbers mean the current one.
    fn position(&self, index: usize) -> Result<Option<u64>> {
        let Some(value) = self.defined(index) else { return Ok(None) };
        let position = match value.as_big_int() {
            Some(position) => position.clone().to_i64()?,
            None => to_i64(value.get::<Coerced<f64>>()?.0),
        };
        Ok(u64::try_from(position).ok())
    }

    fn encoding(&self, index: usize) -> Encoding {
        Encoding::from_name(self.values.get(index))
    }

    fn path(&self, index: usize) -> Result<PathBuf> {
        let value = self.value(index);
        if let Some(text) = value.as_string() {
            return Ok(crate::js::text::display_text(text)?.into());
        }
        let bytes = bytes::to_vec(&value)?;
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            Ok(OsString::from_vec(bytes).into())
        }
        #[cfg(not(unix))]
        Ok(String::from_utf8_lossy(&bytes).into_owned().into())
    }

    fn buffers(&self, index: usize) -> Result<Vec<Value<'js>>> {
        self.value(index).get()
    }
}

fn stats(metadata: &fs::Metadata) -> [i64; 18] {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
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
    #[cfg(not(unix))]
    {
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
}

fn stats_output(
    metadata: io::Result<fs::Metadata>,
    syscall: &'static str,
    path: &Path,
    big: bool,
    quiet: bool,
) -> Outcome {
    match metadata {
        Ok(metadata) => Ok(Output::Stats(Box::new(stats(&metadata)), big)),
        Err(error) if quiet && matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => {
            Ok(Output::Nothing)
        }
        Err(error) => Err(error).on(syscall, path),
    }
}

/// libuv's number for the type of a directory entry.
fn entry_type(kind: io::Result<fs::FileType>) -> i32 {
    let Ok(kind) = kind else { return 0 };
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        let special =
            [(kind.is_fifo(), 4), (kind.is_socket(), 5), (kind.is_char_device(), 6), (kind.is_block_device(), 7)];
        if let Some((_, number)) = special.into_iter().find(|(matches, _)| *matches) {
            return number;
        }
    }
    if kind.is_file() {
        1
    } else if kind.is_dir() {
        2
    } else if kind.is_symlink() {
        3
    } else {
        0
    }
}

fn read_directory(path: &Path, encoding: Encoding, types: bool, syscall: &'static str) -> Outcome {
    let entries = fs::read_dir(path).and_then(Iterator::collect::<io::Result<Vec<_>>>);
    let mut entries: Vec<_> =
        entries.on(syscall, path)?.into_iter().map(|entry| (entry.file_name(), entry.file_type())).collect();
    entries.sort_by(|left, right| left.0.cmp(&right.0));
    let (names, kinds): (Vec<_>, Vec<_>) = entries.into_iter().map(|(name, kind)| (name, entry_type(kind))).unzip();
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

fn remove(path: &Path, retries: u32, recursive: bool, delay: u64) -> Outcome {
    let mut attempt = 0;
    loop {
        let result = match fs::symlink_metadata(path) {
            Ok(metadata) if metadata.is_dir() && recursive => fs::remove_dir_all(path),
            Ok(metadata) if metadata.is_dir() => fs::remove_dir(path),
            Ok(_) => fs::remove_file(path),
            Err(error) => Err(error),
        };
        match result {
            Ok(()) => return Ok(Output::Nothing),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Output::Nothing),
            Err(_) if attempt < retries => {
                attempt += 1;
                std::thread::sleep(std::time::Duration::from_millis(delay * u64::from(attempt)));
            }
            Err(error) => return Err(error).on("rm", path),
        }
    }
}

fn copy_file(source: &Path, target: &Path, mode: i32) -> Outcome {
    const EXCLUSIVE: i32 = 1;
    const FORCE_CLONE: i32 = 4;
    let copy = || {
        if mode & FORCE_CLONE != 0 {
            return Err(io::Error::from(io::ErrorKind::Unsupported));
        }
        // Do not empty the target before the source is known to be readable.
        let input = File::open(source)?;
        if input.metadata()?.is_dir() {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        if mode & EXCLUSIVE != 0 {
            File::create_new(target)?;
        }
        fs::copy(source, target).map(|_| ())
    };
    copy().between("copyfile", source, target)?;
    Ok(Output::Nothing)
}

fn bytes_of(values: &[Value<'_>]) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    for value in values {
        bytes::read(value, |bytes| data.extend_from_slice(bytes))?;
    }
    Ok(data)
}

fn total_length(values: &[Value<'_>]) -> Result<usize> {
    let mut total = 0;
    for value in values {
        total += bytes::read(value, <[u8]>::len)?;
    }
    Ok(total)
}

/// The range of a buffer that a read or write covers.
pub(super) fn range(length: usize, offset: usize, count: usize) -> std::ops::Range<usize> {
    let start = offset.min(length);
    start..start.saturating_add(count).min(length)
}

fn write_bytes(fd: i32, data: &[u8], position: Option<u64>) -> Outcome {
    Ok(Output::Number(files::write(fd, data, position).during("write")? as f64))
}

fn read_bytes(fd: i32, length: usize, position: Option<u64>) -> Outcome {
    let mut data = vec![0; length];
    let count = files::read(fd, &mut data, position).during("read")?;
    data.truncate(count);
    Ok(Output::Read(data))
}

fn read_text(source: Source, flags: i32) -> Outcome {
    let data = match source {
        Source::Descriptor(fd) => files::read_all(fd).during("read")?,
        Source::Path(path) => {
            let fd = files::open(&path, flags, 0o666).on("open", &path)?;
            let data = files::read_all(fd);
            let _ = files::close(fd);
            data.during("read")?
        }
    };
    Ok(Output::Text(
        String::from_utf8(data).unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned()),
    ))
}

fn write_text(target: Source, data: &[u8], flags: i32, mode: u32) -> Outcome {
    match target {
        Source::Descriptor(fd) => files::write_all(fd, data).during("write")?,
        Source::Path(path) => {
            let fd = files::open(&path, flags, mode).on("open", &path)?;
            let result = files::write_all(fd, data);
            let _ = files::close(fd);
            result.during("write")?;
        }
    }
    Ok(Output::Nothing)
}

enum Source {
    Descriptor(i32),
    Path(PathBuf),
}

impl Source {
    fn from(arguments: &Arguments<'_, '_>, index: usize) -> Result<Self> {
        Ok(if arguments.value(index).is_number() {
            Self::Descriptor(arguments.integer(index)?)
        } else {
            Self::Path(arguments.path(index)?)
        })
    }
}

/// Read the arguments of an operation. The result needs no JavaScript.
#[expect(clippy::too_many_lines, reason = "this is a table with a few lines for each operation")]
fn prepare(name: &str, arguments: &Arguments<'_, '_>) -> Result<Work> {
    let nothing = |()| Output::Nothing;
    macro_rules! work {
        ($body:expr) => {
            Box::new(move || $body)
        };
    }
    Ok(match name {
        "access" => {
            let (path, mode) = (arguments.path(0)?, arguments.integer(1)?);
            work!(files::access(&path, mode).on("access", &path).map(nothing))
        }
        "existsSync" => {
            let path = arguments.path(0)?;
            work!(Ok(Output::Flag(path.exists())))
        }
        "open" => {
            let (path, flags, mode) = (arguments.path(0)?, arguments.integer(1)?, arguments.unsigned(2)?);
            work!(Ok(Output::Number(files::open(&path, flags, mode).on("open", &path)?.into())))
        }
        "close" => {
            let fd = arguments.integer(0)?;
            work!(files::close(fd).during("close").map(nothing))
        }
        "read" => {
            let length = bytes::read(&arguments.value(1), <[u8]>::len)?;
            let range = range(length, arguments.size(2)?, arguments.size(3)?);
            let (fd, position) = (arguments.integer(0)?, arguments.position(4)?);
            work!(read_bytes(fd, range.len(), position))
        }
        "readBuffers" => {
            let (fd, position) = (arguments.integer(0)?, arguments.position(2)?);
            let length = total_length(&arguments.buffers(1)?)?;
            work!(read_bytes(fd, length, position))
        }
        "writeBuffer" => {
            let (offset, count) = (arguments.size(2)?, arguments.size(3)?);
            let data = bytes::read(&arguments.value(1), |data| data[range(data.len(), offset, count)].to_vec())?;
            let (fd, position) = (arguments.integer(0)?, arguments.position(4)?);
            work!(write_bytes(fd, &data, position))
        }
        "writeBuffers" => {
            let (fd, position) = (arguments.integer(0)?, arguments.position(2)?);
            let data = bytes_of(&arguments.buffers(1)?)?;
            work!(write_bytes(fd, &data, position))
        }
        "writeString" => {
            let (fd, position, encoding) = (arguments.integer(0)?, arguments.position(2)?, arguments.encoding(3));
            let data = text_bytes(&arguments.value(1), encoding)?;
            work!(write_bytes(fd, &data, position))
        }
        "readFileUtf8" => {
            let (source, flags) = (Source::from(arguments, 0)?, arguments.integer(1)?);
            work!(read_text(source, flags))
        }
        "writeFileUtf8" => {
            let (target, flags, mode) = (Source::from(arguments, 0)?, arguments.integer(2)?, arguments.unsigned(3)?);
            let data = text_bytes(&arguments.value(1), Encoding::Utf8)?;
            work!(write_text(target, &data, flags, mode))
        }
        "rename" => {
            let (from, to) = (arguments.path(0)?, arguments.path(1)?);
            work!(fs::rename(&from, &to).between("rename", &from, &to).map(nothing))
        }
        "ftruncate" => {
            let (fd, length) = (arguments.integer(0)?, to_u64(arguments.number(1)?));
            work!(files::with(fd, |file| file.set_len(length)).during("ftruncate").map(nothing))
        }
        "fsync" => {
            let fd = arguments.integer(0)?;
            work!(files::with(fd, File::sync_all).during("fsync").map(nothing))
        }
        "fdatasync" => {
            let fd = arguments.integer(0)?;
            work!(files::with(fd, File::sync_data).during("fdatasync").map(nothing))
        }
        "rmdir" => {
            let path = arguments.path(0)?;
            work!(fs::remove_dir(&path).on("rmdir", &path).map(nothing))
        }
        "rmSync" => {
            let (path, retries) = (arguments.path(0)?, arguments.unsigned(1)?);
            let (recursive, delay) = (arguments.flag(2), arguments.unsigned(3)?.into());
            work!(remove(&path, retries, recursive, delay))
        }
        "unlink" => {
            let path = arguments.path(0)?;
            work!(fs::remove_file(&path).on("unlink", &path).map(nothing))
        }
        "mkdir" => {
            let (path, mode, recursive) = (arguments.path(0)?, arguments.unsigned(1)?, arguments.flag(2));
            work!(if recursive {
                make_directories(&path, mode)
            } else {
                files::make_directory(&path, mode).on("mkdir", &path).map(nothing)
            })
        }
        "mkdtemp" => {
            let (mut prefix, encoding) = (arguments.path(0)?.into_os_string(), arguments.encoding(1));
            prefix.push("XXXXXX");
            work!(files::make_temporary(&prefix)
                .on("mkdtemp", Path::new(&prefix))
                .map(|path| Output::Name(path, encoding)))
        }
        "readdir" => {
            let (path, encoding, types) = (arguments.path(0)?, arguments.encoding(1), arguments.flag(2));
            work!(read_directory(&path, encoding, types, "scandir"))
        }
        "opendir" => {
            let (path, encoding) = (arguments.path(0)?, arguments.encoding(1));
            work!(read_directory(&path, encoding, true, "opendir"))
        }
        "internalModuleStat" => {
            let path = arguments.path(0)?;
            work!(Ok(Output::Number(match fs::metadata(path) {
                Ok(metadata) => f64::from(u8::from(metadata.is_dir())),
                Err(error) => code_of(&error).into(),
            })))
        }
        "stat" | "lstat" => {
            let (path, big) = (arguments.path(0)?, arguments.flag(1));
            let quiet = arguments.defined(3).is_some() && !arguments.flag(3);
            if name == "stat" {
                work!(stats_output(fs::metadata(&path), "stat", &path, big, quiet))
            } else {
                work!(stats_output(fs::symlink_metadata(&path), "lstat", &path, big, quiet))
            }
        }
        "fstat" => {
            let (fd, big, quiet) = (arguments.integer(0)?, arguments.flag(1), arguments.flag(3));
            work!(match files::with(fd, File::metadata) {
                Ok(metadata) => Ok(Output::Stats(Box::new(stats(&metadata)), big)),
                Err(_) if quiet => Ok(Output::Nothing),
                Err(error) => Err(error).during("fstat"),
            })
        }
        "statfs" => {
            let (path, big) = (arguments.path(0)?, arguments.flag(1));
            work!(files::file_system(&path).on("statfs", &path).map(|numbers| Output::FileSystem(numbers, big)))
        }
        "readlink" => {
            let (path, encoding) = (arguments.path(0)?, arguments.encoding(1));
            work!(fs::read_link(&path)
                .on("readlink", &path)
                .map(|target| Output::Name(target.into_os_string(), encoding)))
        }
        "realpath" => {
            let (path, encoding) = (arguments.path(0)?, arguments.encoding(1));
            work!(fs::canonicalize(&path)
                .on("realpath", &path)
                .map(|target| Output::Name(target.into_os_string(), encoding)))
        }
        "symlink" => {
            let (target, path, flags) = (arguments.path(0)?, arguments.path(1)?, arguments.integer(2)?);
            work!(files::symlink(&target, &path, flags).between("symlink", &target, &path).map(nothing))
        }
        "link" => {
            let (from, to) = (arguments.path(0)?, arguments.path(1)?);
            work!(fs::hard_link(&from, &to).between("link", &from, &to).map(nothing))
        }
        "copyFile" => {
            let (from, to, mode) = (arguments.path(0)?, arguments.path(1)?, arguments.integer(2)?);
            work!(copy_file(&from, &to, mode))
        }
        "chmod" => {
            let (path, mode) = (arguments.path(0)?, arguments.unsigned(1)?);
            work!(files::change_mode(&path, mode).on("chmod", &path).map(nothing))
        }
        "fchmod" => {
            let (fd, mode) = (arguments.integer(0)?, arguments.unsigned(1)?);
            work!(files::change_descriptor_mode(fd, mode).during("fchmod").map(nothing))
        }
        "chown" | "lchown" => {
            let (path, user, group) = (arguments.path(0)?, arguments.unsigned(1)?, arguments.unsigned(2)?);
            let follow = name == "chown";
            let syscall = if follow { "chown" } else { "lchown" };
            work!(files::change_owner(&path, user, group, follow).on(syscall, &path).map(nothing))
        }
        "fchown" => {
            let (fd, user, group) = (arguments.integer(0)?, arguments.unsigned(1)?, arguments.unsigned(2)?);
            work!(files::change_descriptor_owner(fd, user, group).during("fchown").map(nothing))
        }
        "utimes" | "lutimes" => {
            let (path, times) = (arguments.path(0)?, files::times(arguments.number(1)?, arguments.number(2)?));
            if name == "utimes" {
                work!(times.and_then(|times| fs::set_times(&path, times)).on("utime", &path).map(nothing))
            } else {
                work!(times.and_then(|times| fs::set_times_nofollow(&path, times)).on("lutime", &path).map(nothing))
            }
        }
        "futimes" => {
            let (fd, times) = (arguments.integer(0)?, files::times(arguments.number(1)?, arguments.number(2)?));
            work!(files::with(fd, |file| file.set_times(times?)).during("futime").map(nothing))
        }
        _ => {
            let message = format!("fs operation '{name}' is not available in mongo-sh");
            return Err(Exception::throw_message(arguments.ctx, &message));
        }
    })
}

pub(super) fn text_bytes(value: &Value<'_>, encoding: Encoding) -> Result<Vec<u8>> {
    match value.as_string() {
        Some(text) => crate::js::text::with_code_units(text, |units| encoding.encode(units)),
        None => bytes::to_vec(value),
    }
}

pub(super) fn encoded<'js>(ctx: &Ctx<'js>, name: Vec<u8>, encoding: Encoding) -> Result<Value<'js>> {
    if encoding == Encoding::Buffer {
        // Node's library expects a Buffer, which is a Uint8Array with another prototype.
        let buffer: Object = crate::node::internal(ctx, "internal/buffer")?;
        let array = bytes::array(ctx, name)?;
        array.as_object().set_prototype(Some(&buffer.get::<_, Object>("FastBuffer")?.get("prototype")?))?;
        return array.into_js(ctx);
    }
    encoding.decode(&name).into_js(ctx)
}

/// Spread bytes over the buffers of a read and return the count.
fn fill<'js>(ctx: &Ctx<'js>, name: &str, values: &[Value<'js>], data: &[u8]) -> Result<()> {
    let arguments = Arguments { ctx, values };
    if name == "read" {
        let offset = arguments.size(2)?;
        return bytes::write(&arguments.value(1), |target| copy_into(target, offset, data));
    }
    let mut rest = data;
    for buffer in arguments.buffers(1)? {
        let count = bytes::write(&buffer, |target| {
            let count = rest.len().min(target.len());
            copy_into(target, 0, &rest[..count]);
            count
        })?;
        rest = &rest[count..];
    }
    Ok(())
}

/// A script can shrink a buffer while a read is running.
fn copy_into(target: &mut [u8], offset: usize, data: &[u8]) {
    let range = range(target.len(), offset, data.len());
    let count = range.len();
    target[range].copy_from_slice(&data[..count]);
}

fn numbers<'js>(ctx: &Ctx<'js>, numbers: impl Iterator<Item = i64>, big: bool) -> Result<Value<'js>> {
    if big {
        return TypedArray::<i64>::new(ctx.clone(), numbers.collect::<Vec<_>>())?.into_js(ctx);
    }
    TypedArray::<f64>::new(ctx.clone(), numbers.map(|number| number as f64).collect::<Vec<_>>())?.into_js(ctx)
}

fn output_value<'js>(ctx: &Ctx<'js>, name: &str, arguments: &[Value<'js>], output: Output) -> Result<Value<'js>> {
    match output {
        Output::Nothing => Ok(Value::new_undefined(ctx.clone())),
        Output::Flag(flag) => flag.into_js(ctx),
        Output::Number(number) => number.into_js(ctx),
        Output::Name(name, encoding) => encoded(ctx, name.into_encoded_bytes(), encoding),
        Output::Text(text) => text.into_js(ctx),
        Output::Read(data) => {
            fill(ctx, name, arguments, &data)?;
            (data.len() as f64).into_js(ctx)
        }
        Output::Stats(stats, big) => numbers(ctx, stats.into_iter(), big),
        Output::FileSystem(values, big) => numbers(ctx, values.into_iter().map(u64::cast_signed), big),
        Output::Names(names, types, encoding) => {
            let output = Array::new(ctx.clone())?;
            for (index, name) in names.into_iter().enumerate() {
                output.set(index, encoded(ctx, name.into_encoded_bytes(), encoding)?)?;
            }
            match types {
                Some(types) => vec![output.into_value(), types.into_js(ctx)?].into_js(ctx),
                None => output.into_js(ctx),
            }
        }
    }
}

fn failure_value<'js>(ctx: &Ctx<'js>, failure: Failure) -> Result<Value<'js>> {
    let (name, message) = errno::describe(failure.code);
    let text = |path: &PathBuf| path.to_string_lossy().into_owned();
    let mut description = format!("{name}: {message}, {}", failure.syscall);
    if let Some(path) = &failure.path {
        description.push_str(&format!(" '{}'", text(path)));
    }
    if let Some(target) = &failure.target {
        description.push_str(&format!(" -> '{}'", text(target)));
    }
    let constructor: rquickjs::Constructor = Builtin::Error.get(ctx)?;
    let error: Object = constructor.construct((description,))?;
    error.set("errno", failure.code)?;
    error.set("code", name)?;
    error.set("syscall", failure.syscall)?;
    if let Some(path) = &failure.path {
        error.set("path", text(path))?;
    }
    if let Some(target) = &failure.target {
        error.set("dest", text(target))?;
    }
    error.into_js(ctx)
}

/// The JavaScript error for a failed call that involves paths.
pub(in crate::node) fn path_error<'js>(
    ctx: &Ctx<'js>,
    error: &io::Error,
    syscall: &'static str,
    path: &Path,
    target: Option<&Path>,
) -> Result<Value<'js>> {
    let (path, target) = (Some(path.to_owned()), target.map(Path::to_owned));
    failure_value(ctx, Failure { code: code_of(error), syscall, path, target })
}

/// Read straight into the caller's buffer, without the copy that a worker needs.
fn read_in_place(arguments: &Arguments<'_, '_>) -> Result<Outcome> {
    let (offset, count) = (arguments.size(2)?, arguments.size(3)?);
    let (fd, position) = (arguments.integer(0)?, arguments.position(4)?);
    let count = bytes::write(&arguments.value(1), |target| {
        let range = range(target.len(), offset, count);
        files::read(fd, &mut target[range], position)
    })?;
    Ok(count.during("read").map(|count| Output::Number(count as f64)))
}

/// Run an operation now. Returns the error instead of throwing it.
fn run<'js>(ctx: Ctx<'js>, name: String, arguments: Vec<Value<'js>>) -> Result<Object<'js>> {
    let input = Arguments { ctx: &ctx, values: &arguments };
    let outcome = if name == "read" { read_in_place(&input)? } else { prepare(&name, &input)?() };
    Ok(match outcome {
        Ok(output) => object!(ctx; "value" => output_value(&ctx, &name, &arguments, output)?),
        Err(failure) => object!(ctx; "error" => failure_value(&ctx, failure)?),
    })
}

/// Run an operation on a worker thread and then call `callback(error, value)`.
fn submit<'js>(ctx: Ctx<'js>, name: String, arguments: Vec<Value<'js>>, callback: Function<'js>) -> Result<()> {
    let work = prepare(&name, &Arguments { ctx: &ctx, values: &arguments })?;
    pending::spawn_blocking(&ctx, callback, arguments, move || {
        let outcome = work();
        pending::finish(move |ctx, arguments| {
            Ok(match outcome {
                Ok(output) => vec![Value::new_null(ctx.clone()), output_value(ctx, &name, arguments, output)?],
                Err(failure) => vec![failure_value(ctx, failure)?],
            })
        })
    });
    Ok(())
}

pub(super) fn fs<'js>(ctx: &Ctx<'js>, binding: &Object<'js>) -> Result<()> {
    functions!(ctx, binding; "run" => run; "submit" => submit;);
    Ok(())
}
