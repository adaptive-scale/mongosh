use std::{
    fs::File,
    io::{self, Read},
    mem::MaybeUninit,
    os::fd::AsRawFd,
    task::{ready, Context, Poll},
};

use tokio::io::unix::AsyncFd;

use super::files;

/// What the user types. The terminal stays in blocking mode, because it is
/// the same one for the shell and for the programs that started it.
pub(super) struct Input(AsyncFd<File>);

impl Input {
    pub(super) fn new(fd: i32) -> io::Result<Self> {
        if !files::is_terminal(fd) {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        }
        AsyncFd::new(files::with(fd, File::try_clone)?).map(Self)
    }

    pub(super) fn poll(&mut self, cx: &mut Context<'_>, target: &mut [u8]) -> Poll<io::Result<usize>> {
        loop {
            let mut ready = ready!(self.0.poll_read_ready(cx))?;
            let mut state = libc::pollfd { fd: self.0.get_ref().as_raw_fd(), events: libc::POLLIN, revents: 0 };
            // SAFETY: the call gets one valid entry, and returns at once.
            if unsafe { libc::poll(&mut state, 1, 0) } > 0 {
                return Poll::Ready(self.0.get_ref().read(target));
            }
            // Another reader was faster.
            ready.clear_ready();
        }
    }
}

pub(super) struct Mode(libc::termios);

impl Mode {
    pub(super) fn of(fd: i32) -> io::Result<Self> {
        let mut mode = MaybeUninit::uninit();
        // SAFETY: the call only writes to the structure.
        if unsafe { libc::tcgetattr(fd, mode.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the call filled in the structure, because it succeeded.
        Ok(Self(unsafe { mode.assume_init() }))
    }

    /// Every key arrives at once, without an echo. These are the flags of libuv.
    pub(super) fn raw(&self) -> Self {
        let mut mode = self.0;
        mode.c_iflag &= !(libc::BRKINT | libc::ICRNL | libc::INPCK | libc::ISTRIP | libc::IXON);
        mode.c_oflag |= libc::ONLCR;
        mode.c_cflag |= libc::CS8;
        mode.c_lflag &= !(libc::ECHO | libc::ICANON | libc::IEXTEN | libc::ISIG);
        mode.c_cc[libc::VMIN] = 1;
        mode.c_cc[libc::VTIME] = 0;
        Self(mode)
    }

    pub(super) fn apply(&self, fd: i32) -> io::Result<()> {
        // SAFETY: the call only reads the structure.
        if unsafe { libc::tcsetattr(fd, libc::TCSADRAIN, &self.0) } == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
}

/// The columns and rows of a terminal.
pub(in crate::node) fn size(fd: i32) -> Vec<u16> {
    let mut size = MaybeUninit::<libc::winsize>::zeroed();
    // SAFETY: the call only writes to this structure, which is valid when zeroed.
    let (status, size) = unsafe { (libc::ioctl(fd, libc::TIOCGWINSZ, size.as_mut_ptr()), size.assume_init()) };
    if status == 0 && size.ws_col > 0 {
        vec![size.ws_col, size.ws_row]
    } else {
        vec![80, 24]
    }
}
