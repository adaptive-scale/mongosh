use std::{
    io,
    mem::MaybeUninit,
    os::windows::io::AsRawHandle,
    pin::Pin,
    task::{ready, Context, Poll},
};

use tokio::io::{AsyncRead, ReadBuf, Stdin};
use windows_sys::Win32::System::Console::{
    GetConsoleMode, GetConsoleScreenBufferInfo, SetConsoleMode, ENABLE_ECHO_INPUT, ENABLE_LINE_INPUT,
    ENABLE_PROCESSED_INPUT, ENABLE_VIRTUAL_TERMINAL_INPUT,
};

use super::files;

/// What the user types.
pub(super) struct Input(Stdin);

impl Input {
    pub(super) fn new(fd: i32) -> io::Result<Self> {
        if fd == 0 && files::is_terminal(fd) {
            Ok(Self(tokio::io::stdin()))
        } else {
            Err(io::ErrorKind::InvalidInput.into())
        }
    }

    pub(super) fn poll(&mut self, cx: &mut Context<'_>, target: &mut [u8]) -> Poll<io::Result<usize>> {
        let mut buffer = ReadBuf::new(target);
        ready!(Pin::new(&mut self.0).poll_read(cx, &mut buffer))?;
        Poll::Ready(Ok(buffer.filled().len()))
    }
}

fn check(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

pub(super) struct Mode(u32);

impl Mode {
    pub(super) fn of(fd: i32) -> io::Result<Self> {
        files::with(fd, |file| {
            let mut mode = 0;
            // SAFETY: the handle is open, and the call only writes to `mode`.
            check(unsafe { GetConsoleMode(file.as_raw_handle(), &mut mode) }).map(|()| Self(mode))
        })
    }

    /// Every key arrives at once, without an echo.
    pub(super) fn raw(&self) -> Self {
        let cooked = ENABLE_ECHO_INPUT | ENABLE_LINE_INPUT | ENABLE_PROCESSED_INPUT;
        Self((self.0 & !cooked) | ENABLE_VIRTUAL_TERMINAL_INPUT)
    }

    pub(super) fn apply(&self, fd: i32) -> io::Result<()> {
        // SAFETY: the handle is open.
        files::with(fd, |file| check(unsafe { SetConsoleMode(file.as_raw_handle(), self.0) }))
    }
}

/// The columns and rows of a terminal.
pub(in crate::node) fn size(fd: i32) -> Vec<u16> {
    let size = files::with(fd, |file| {
        let mut info = MaybeUninit::uninit();
        // SAFETY: the handle is open, and the call only writes to the structure.
        check(unsafe { GetConsoleScreenBufferInfo(file.as_raw_handle(), info.as_mut_ptr()) })?;
        // SAFETY: the call filled in the structure, because it succeeded.
        let window = unsafe { info.assume_init() }.srWindow;
        Ok([window.Right - window.Left + 1, window.Bottom - window.Top + 1])
    });
    size.map_or_else(|_| vec![80, 24], |size| size.into_iter().map(i16::unsigned_abs).collect())
}
