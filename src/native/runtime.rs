//! The process runtime and interruptible blocking used by the shell thread.

use std::{
    future::Future,
    sync::{
        atomic::{AtomicBool, Ordering},
        OnceLock,
    },
};

use tokio::sync::Notify;

static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
static INTERRUPTED: AtomicBool = AtomicBool::new(false);
static INTERRUPT_NOTIFY: Notify = Notify::const_new();

pub fn runtime() -> &'static tokio::runtime::Runtime {
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            // Keep driver tasks and the REPL signal listener running while JS is busy.
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("failed to start the async runtime")
    })
}

/// Ask the running evaluation to stop (Ctrl-C in the REPL).
pub fn request_interrupt() {
    INTERRUPTED.store(true, Ordering::SeqCst);
    INTERRUPT_NOTIFY.notify_waiters();
}

pub fn clear_interrupt() {
    INTERRUPTED.store(false, Ordering::SeqCst);
}

pub fn interrupt_requested() -> bool {
    INTERRUPTED.load(Ordering::SeqCst)
}

pub(crate) struct WasInterrupted;

/// Block the JS thread on a driver future, giving up early on Ctrl-C.
pub(crate) fn block_on<F: Future>(fut: F) -> Result<F::Output, WasInterrupted> {
    runtime().block_on(async {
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
