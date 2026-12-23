//! `internalBinding('tty_wrap')`: terminals.

use std::{
    io,
    pin::Pin,
    sync::Mutex,
    task::{ready, Context, Poll},
};

use rquickjs::{Class, Ctx, Function, IntoJs, Object, Result, Value};
use tokio::io::{AsyncRead, ReadBuf};

use super::{
    fs::files,
    functions,
    pipe::{ChildPipe, End},
};
use crate::{
    js::number::to_u64,
    node::{bytes, errno},
    process, runtime,
    scheduler::pending,
};

#[cfg(unix)]
#[path = "tty/unix.rs"]
mod system;
#[cfg(windows)]
#[path = "tty/windows.rs"]
mod system;

pub(in crate::node) use system::size;
use system::{Input, Mode};

/// The terminal that a script changed, and how it was before that.
static CHANGED: Mutex<Option<(i32, Mode)>> = Mutex::new(None);

/// Undo what a script changed about the terminal.
pub(crate) fn restore() {
    let changed = CHANGED.lock().ok().and_then(|mut changed| changed.take());
    if let Some((fd, mode)) = changed {
        let _ = mode.apply(fd);
    }
}

fn set_raw_mode(fd: i32, raw: bool) -> io::Result<()> {
    if !raw {
        restore();
        return Ok(());
    }
    let current = Mode::of(fd)?;
    current.raw().apply(fd)?;
    if let Ok(mut changed) = CHANGED.lock() {
        changed.get_or_insert((fd, current));
    }
    Ok(())
}

/// Returns 0 or libuv's number for the error.
fn status(result: io::Result<()>) -> i32 {
    result.map_or_else(|error| errno::of(&error), |()| 0)
}

fn open(ctx: Ctx<'_>, fd: i32) -> Result<Value<'_>> {
    let _runtime = runtime::shared().enter();
    match Input::new(fd) {
        Ok(input) => ChildPipe::create(&ctx, Some(End::Read(Box::new(input)))),
        Err(error) => errno::of(&error).into_js(&ctx),
    }
}

fn write(fd: i32, data: Value<'_>) -> Result<i32> {
    let data = bytes::to_vec(&data)?;
    Ok(if matches!(fd, 1 | 2) {
        process::write_bytes(&data, fd == 2);
        0
    } else {
        status(files::write_all(fd, &data))
    })
}

pub(super) fn terminals<'js>(ctx: &Ctx<'js>, binding: &Object<'js>) -> Result<()> {
    functions!(ctx, binding;
        "isTTY" => files::is_terminal;
        "open" => open;
        "read" => |ctx: Ctx<'js>, input: Class<'js, ChildPipe>, callback: Function<'js>| {
            Ok::<_, rquickjs::Error>(input.try_borrow()?.transfer(&ctx, callback, None))
        };
        // Stop a read. Its callback is not called any more.
        "stop" => |ctx: Ctx<'js>, input: Class<'js, ChildPipe>, operation: f64| -> Result<()> {
            pending::abandon(&ctx, to_u64(operation));
            input.try_borrow()?.close();
            Ok(())
        };
        "setReferenced" => |ctx: Ctx<'js>, id: f64, referenced: bool| {
            pending::set_referenced(&ctx, to_u64(id), referenced);
        };
        "write" => write;
        "setRawMode" => |fd: i32, raw: bool| status(set_raw_mode(fd, raw));
        "windowSize" => size;
    );
    Ok(())
}

impl AsyncRead for Input {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buffer: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let count = ready!(self.get_mut().poll(cx, buffer.initialize_unfilled()))?;
        buffer.advance(count);
        Poll::Ready(Ok(()))
    }
}
