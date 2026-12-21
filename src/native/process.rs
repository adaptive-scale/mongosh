//! Terminal and operating-system operations exposed to shell commands.

use std::{
    io::Write,
    time::{Duration, Instant},
};

use rquickjs::{Ctx, Exception, Result as JsResult};

use super::{block_on, shutdown, throw_interrupted, WasInterrupted};

pub fn write_text(text: &str, to_stderr: bool) {
    // A closed pipe (`mongo-sh ... | head`) is not an error worth reporting.
    if to_stderr {
        let mut err = std::io::stderr().lock();
        let _ = err.write_all(text.as_bytes());
        let _ = err.flush();
    } else {
        let mut out = std::io::stdout().lock();
        if out.write_all(text.as_bytes()).is_err() || out.flush().is_err() {
            std::process::exit(0);
        }
    }
}

pub fn sleep(ctx: &Ctx<'_>, milliseconds: f64) -> JsResult<()> {
    let delay = Duration::try_from_secs_f64(milliseconds.max(0.0) / 1000.0)
        .map_err(|_| Exception::throw_range(ctx, "Sleep duration is out of range"))?;
    let start = Instant::now();
    loop {
        while ctx.execute_pending_job() {}
        let next_timer = crate::timers::tick(ctx)?;
        let remaining = delay.saturating_sub(start.elapsed());
        if remaining.is_zero() {
            while ctx.execute_pending_job() {}
            return Ok(());
        }
        let next_wake = next_timer.map_or(remaining, |next| next.min(remaining));
        sleep_for(ctx, next_wake)?;
    }
}

pub(crate) fn sleep_for(ctx: &Ctx<'_>, delay: Duration) -> JsResult<()> {
    block_on(async { tokio::time::sleep(delay).await }).map_err(|WasInterrupted| throw_interrupted(ctx))
}

pub fn read_text_file(ctx: &Ctx<'_>, path: &str) -> JsResult<String> {
    // Worded like Node's fs errors, which is what mongosh reports.
    std::fs::read_to_string(path).map_err(|err| {
        let reason = match err.kind() {
            std::io::ErrorKind::NotFound => "ENOENT: no such file or directory, open".to_string(),
            std::io::ErrorKind::PermissionDenied => "EACCES: permission denied, open".to_string(),
            std::io::ErrorKind::IsADirectory => {
                return Exception::throw_message(ctx, "EISDIR: illegal operation on a directory, read");
            }
            std::io::ErrorKind::InvalidData => "EILSEQ: file is not valid UTF-8, read".to_string(),
            _ => format!("EIO: {err}, open"),
        };
        let display = if path == "-" {
            std::env::current_dir()
                .map(|directory| directory.join(path).display().to_string())
                .unwrap_or_else(|_| path.to_owned())
        } else {
            path.to_owned()
        };
        Exception::throw_message(ctx, &format!("{reason} '{display}'"))
    })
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
