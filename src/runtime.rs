//! The process runtime and interruptible blocking used by the shell thread.

use std::{
    future::Future,
    sync::{
        atomic::{AtomicBool, Ordering},
        OnceLock,
    },
    time::Duration,
};

use rquickjs::{Ctx, Result as JsResult};
use tokio::sync::Notify;

static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
static SIGNAL_HANDLER: OnceLock<()> = OnceLock::new();
static EVALUATING: AtomicBool = AtomicBool::new(false);
static INTERRUPTED: AtomicBool = AtomicBool::new(false);
static INTERRUPT_NOTIFY: Notify = Notify::const_new();

pub(crate) fn shared() -> &'static tokio::runtime::Runtime {
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            // Keep driver tasks and the signal listener running while JS is busy.
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("failed to start the async runtime")
    })
}

/// Ask the running evaluation to stop on Ctrl-C.
fn request_interrupt() {
    INTERRUPTED.store(true, Ordering::SeqCst);
    INTERRUPT_NOTIFY.notify_waiters();
}

pub(crate) fn clear_interrupt() {
    INTERRUPTED.store(false, Ordering::SeqCst);
}

pub(crate) fn interrupt_requested() -> bool {
    INTERRUPTED.load(Ordering::SeqCst)
}

pub(crate) struct Evaluating;

pub(crate) fn evaluation_in_progress() -> bool {
    EVALUATING.load(Ordering::SeqCst)
}

impl Evaluating {
    pub(crate) fn start() -> Self {
        clear_interrupt();
        EVALUATING.store(true, Ordering::SeqCst);
        Self
    }
}

/// Clean up after Ctrl-C. Only pressing it again stops this too.
pub(crate) fn despite_interrupt<T>(clean_up: impl FnOnce() -> T) -> T {
    let interrupted = INTERRUPTED.swap(false, Ordering::SeqCst);
    let result = clean_up();
    if interrupted {
        INTERRUPTED.store(true, Ordering::SeqCst);
    }
    result
}

impl Drop for Evaluating {
    fn drop(&mut self) {
        EVALUATING.store(false, Ordering::SeqCst);
    }
}

pub(crate) fn install_interrupt_handler() {
    SIGNAL_HANDLER.get_or_init(|| {
        let runtime = shared();
        let _guard = runtime.enter();
        #[cfg(unix)]
        let listener = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt());
        #[cfg(windows)]
        let listener = tokio::signal::windows::ctrl_c();
        let Ok(mut listener) = listener else { return };
        runtime.spawn(async move {
            while listener.recv().await.is_some() {
                if EVALUATING.load(Ordering::SeqCst) {
                    request_interrupt();
                }
            }
        });
    });
}

/// Put the terminal back before SIGTERM ends the shell. Raw mode would
/// otherwise outlive it and leave the user's prompt without echo.
#[cfg(unix)]
pub(crate) fn restore_terminal_on_termination() {
    use tokio::signal::unix::{signal, SignalKind};

    let mut saved = std::mem::MaybeUninit::uninit();
    // SAFETY: tcgetattr fills the buffer when it returns 0.
    if unsafe { libc::tcgetattr(libc::STDIN_FILENO, saved.as_mut_ptr()) } != 0 {
        return;
    }
    // SAFETY: tcgetattr returned 0.
    let saved = unsafe { saved.assume_init() };
    let _guard = shared().enter();
    let Ok(mut listener) = signal(SignalKind::terminate()) else { return };
    shared().spawn(async move {
        if listener.recv().await.is_none() {
            return;
        }
        // The shell thread may hold the stdout lock, so write to the terminal directly.
        const BRACKETED_PASTE_OFF: &[u8] = b"\x1b[?2004l\r\n";
        // SAFETY: the bytes and the saved settings outlive these calls, which keep no reference to them.
        unsafe {
            libc::write(libc::STDIN_FILENO, BRACKETED_PASTE_OFF.as_ptr().cast(), BRACKETED_PASTE_OFF.len());
            libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &saved);
            libc::signal(libc::SIGTERM, libc::SIG_DFL);
            libc::raise(libc::SIGTERM);
        }
    });
}

pub(crate) struct WasInterrupted;

/// Wait for Ctrl-C, in a task that the interrupted statement leaves behind.
pub(crate) async fn interrupted() {
    let interrupted = INTERRUPT_NOTIFY.notified();
    tokio::pin!(interrupted);
    interrupted.as_mut().enable();
    if !interrupt_requested() {
        interrupted.await;
    }
}

/// Block the JS thread on a driver future, giving up early on Ctrl-C.
pub(crate) fn block_on<F: Future>(fut: F) -> Result<F::Output, WasInterrupted> {
    shared().block_on(async {
        let interrupted = INTERRUPT_NOTIFY.notified();
        tokio::pin!(interrupted);
        // Register before checking the flag so a signal cannot slip between.
        interrupted.as_mut().enable();
        if interrupt_requested() {
            return Err(WasInterrupted);
        }
        tokio::select! {
            biased;
            _ = &mut interrupted => Err(WasInterrupted),
            out = fut => Ok(out),
        }
    })
}

pub(crate) fn throw_interrupted(ctx: &Ctx<'_>) -> rquickjs::Error {
    match crate::errors::interrupted(ctx.clone()) {
        Ok(value) => {
            // SAFETY: QuickJS owns the active context and recognizes this Error as an
            // interruption while unwinding JavaScript catch/finally blocks.
            unsafe { rquickjs::qjs::JS_SetUncatchableError(ctx.as_raw().as_ptr(), value.as_raw()) };
            ctx.throw(value.into_value())
        }
        Err(e) => e,
    }
}

pub(crate) fn sleep_for(ctx: &Ctx<'_>, delay: Duration) -> JsResult<()> {
    block_on(async { tokio::time::sleep(delay).await }).map_err(|WasInterrupted| throw_interrupted(ctx))
}
