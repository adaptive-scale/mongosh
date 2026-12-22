//! Terminal and operating-system operations exposed to shell commands.

use std::{fmt, io::Write, time::Duration};

use rquickjs::{Constructor, Ctx, Exception, Object, Result as JsResult};

use super::{block_on, shutdown, throw_interrupted, WasInterrupted};

pub fn write_text(text: &str, to_stderr: bool) {
    // A closed pipe (`mongo-sh ... | head`) is not an error worth reporting.
    if to_stderr {
        let mut err = std::io::stderr().lock();
        let _ = err.write_all(text.as_bytes());
        let _ = err.flush();
    } else {
        write_stdout(format_args!("{text}"));
    }
}

pub(crate) fn write_stdout(text: fmt::Arguments<'_>) {
    let mut out = std::io::stdout().lock();
    let Err(error) = out.write_fmt(text).and_then(|()| out.flush()) else { return };
    // A closed pipe means the reader has seen enough. Any other failure loses
    // output the user asked for, and a script must not look successful then.
    if error.kind() == std::io::ErrorKind::BrokenPipe {
        exit_process(0);
    }
    write_text(&format!("mongo-sh: cannot write output: {error}\n"), true);
    exit_process(1);
}

/// Like println!, but a failed write ends the shell instead of panicking.
macro_rules! print_line {
    ($($text:tt)*) => {
        $crate::native::write_stdout(format_args!("{}\n", format_args!($($text)*)))
    };
}
pub(crate) use print_line;

pub(crate) fn sleep_for(ctx: &Ctx<'_>, delay: Duration) -> JsResult<()> {
    block_on(async { tokio::time::sleep(delay).await }).map_err(|WasInterrupted| throw_interrupted(ctx))
}

pub fn read_text_file(ctx: &Ctx<'_>, path: &str) -> JsResult<String> {
    let path = if path.is_empty() { "." } else { path };
    let path = std::path::absolute(path).map_err(|error| Exception::throw_message(ctx, &error.to_string()))?;
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) => return Err(ctx.throw(file_error(ctx, &path, error)?.into_value())),
    };
    Ok(String::from_utf8(bytes).unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned()))
}

fn file_error<'js>(ctx: &Ctx<'js>, path: &std::path::Path, err: std::io::Error) -> JsResult<Object<'js>> {
    use std::io::ErrorKind;
    let (code, message, syscall) = match err.kind() {
        ErrorKind::NotFound => ("ENOENT", "no such file or directory".to_owned(), "open"),
        ErrorKind::PermissionDenied => ("EACCES", "permission denied".to_owned(), "open"),
        ErrorKind::IsADirectory => ("EISDIR", "illegal operation on a directory".to_owned(), "read"),
        ErrorKind::NotADirectory => ("ENOTDIR", "not a directory".to_owned(), "open"),
        _ => ("EIO", err.to_string(), "open"),
    };
    let path = path.to_string_lossy();
    let message = if syscall == "read" {
        format!("{code}: {message}, {syscall}")
    } else {
        format!("{code}: {message}, {syscall} '{path}'")
    };
    let constructor: Constructor = crate::engine::msh(ctx).get("errorConstructor")?;
    let error: Object = constructor.construct((message,))?;
    if let Some(errno) = err.raw_os_error() {
        error.set("errno", -errno.saturating_abs())?;
    }
    error.set("syscall", syscall)?;
    error.set("code", code)?;
    if syscall == "open" {
        error.set("path", path.as_ref())?;
    }
    Ok(error)
}

pub fn cwd() -> String {
    std::env::current_dir().map(|path| path.to_string_lossy().into_owned()).unwrap_or_default()
}

pub fn chdir(ctx: &Ctx<'_>, path: &str) -> JsResult<()> {
    std::env::set_current_dir(path)
        .map_err(|err| Exception::throw_message(ctx, &format!("cannot change directory to '{path}': {err}")))
}

pub fn password_prompt(ctx: &Ctx<'_>, prompt: Option<&str>) -> JsResult<String> {
    read_password(prompt.unwrap_or("Enter password: "))
        .map_err(|err| Exception::throw_message(ctx, &format!("could not read password: {err}")))
}

pub fn read_password(prompt: &str) -> std::io::Result<String> {
    let config = rpassword::ConfigBuilder::new().password_feedback_mask('*').build();
    rpassword::prompt_password_with_config(prompt, config)
}

pub fn exit_process(code: i32) -> ! {
    crate::terminal_color::reset_title();
    let _ = std::io::stdout().flush();
    shutdown();
    std::process::exit(code);
}
