//! Terminal and operating-system operations exposed to shell commands.

use std::{
    fmt,
    io::{IsTerminal, Write},
    sync::OnceLock,
};

use rquickjs::{Constructor, Ctx, Exception, Object, Result as JsResult};

use crate::js::Builtin;

static CLEANUP: OnceLock<fn()> = OnceLock::new();

/// Run a cleanup when the shell exits through `exit_process`.
pub(crate) fn before_exit(cleanup: fn()) {
    CLEANUP.get_or_init(|| cleanup);
}

pub(crate) fn write_text(text: &str, to_stderr: bool) {
    write_bytes(text.as_bytes(), to_stderr);
}

pub(crate) fn write_bytes(bytes: &[u8], to_stderr: bool) {
    // A closed pipe (`mongo-sh ... | head`) is not an error worth reporting.
    if to_stderr {
        let mut err = std::io::stderr().lock();
        let _ = err.write_all(bytes);
        let _ = err.flush();
    } else {
        let mut out = std::io::stdout().lock();
        check_output(out.write_all(bytes).and_then(|()| out.flush()));
    }
}

pub(crate) fn write_stdout(text: fmt::Arguments<'_>) {
    let mut out = std::io::stdout().lock();
    check_output(out.write_fmt(text).and_then(|()| out.flush()));
}

fn check_output(result: std::io::Result<()>) {
    let Err(error) = result else { return };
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
        $crate::process::write_stdout(format_args!("{}\n", format_args!($($text)*)))
    };
}
pub(crate) use print_line;

pub(crate) fn read_text_file(ctx: &Ctx<'_>, path: &str) -> JsResult<String> {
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
    let constructor: Constructor = Builtin::Error.get(ctx)?;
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

pub(crate) fn cwd() -> String {
    std::env::current_dir().map_or_default(|path| path.to_string_lossy().into_owned())
}

pub(crate) fn chdir(ctx: &Ctx<'_>, path: &str) -> JsResult<()> {
    std::env::set_current_dir(path)
        .map_err(|err| Exception::throw_message(ctx, &format!("cannot change directory to '{path}': {err}")))
}

pub(crate) fn password_prompt(ctx: &Ctx<'_>, prompt: Option<&str>) -> JsResult<String> {
    read_password(prompt.unwrap_or("Enter password: "))
        .map_err(|err| Exception::throw_message(ctx, &format!("could not read password: {err}")))
}

pub(crate) fn read_password(prompt: &str) -> std::io::Result<String> {
    let config = rpassword::ConfigBuilder::new().password_feedback_mask('*').build();
    rpassword::prompt_password_with_config(prompt, config)
}

/// Ask a yes-or-no question. Without a terminal to ask it in, the answer is yes.
pub(crate) fn confirm(ctx: &Ctx<'_>, question: &str) -> JsResult<bool> {
    let input = std::io::stdin();
    if !input.is_terminal() {
        return Ok(true);
    }
    write_text(&format!("{question} "), false);
    // The terminal delivers complete lines, so reading does not wait after this.
    #[cfg(unix)]
    {
        let ready = async { tokio::io::unix::AsyncFd::new(std::io::stdin())?.readable().await.map(drop) };
        let _ = crate::runtime::block_on(ready).map_err(|_| crate::runtime::throw_interrupted(ctx))?;
    }
    let mut answer = String::new();
    input
        .read_line(&mut answer)
        .map_err(|error| Exception::throw_message(ctx, &format!("could not read the answer: {error}")))?;
    Ok(!answer.trim().to_lowercase().starts_with('n'))
}

pub(crate) fn exit_process(code: i32) -> ! {
    crate::terminal_color::reset_title();
    crate::node::restore_terminal();
    let _ = std::io::stdout().flush();
    crate::session_log::close();
    if let Some(cleanup) = CLEANUP.get() {
        cleanup();
    }
    std::process::exit(code);
}
