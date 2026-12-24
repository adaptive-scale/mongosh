//! Work that runs outside the JavaScript thread.
//!
//! A worker only handles owned Rust data. It sends its plain result back, and
//! the shell thread turns it into JavaScript values in a scheduler turn.

use std::{
    cell::RefCell,
    collections::BTreeMap,
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex, MutexGuard, PoisonError,
    },
};

use rquickjs::{function::Rest, Ctx, Function, Result, Value};
use tokio::sync::Notify;

use crate::{
    js::{continuation, install, js_state, state},
    runtime,
};

/// Turns the result of a worker into the arguments of its callback.
pub(crate) type Finish = Box<dyn for<'js> FnOnce(&Ctx<'js>, &[Value<'js>]) -> Result<Vec<Value<'js>>> + Send>;

/// Box a closure as a `Finish`. The bound tells the compiler that the closure
/// works for any context.
pub(crate) fn finish(
    finish: impl for<'js> FnOnce(&Ctx<'js>, &[Value<'js>]) -> Result<Vec<Value<'js>>> + Send + 'static,
) -> Finish {
    Box::new(finish)
}

static FINISHED: Mutex<Vec<(u64, Finish)>> = Mutex::new(Vec::new());
/// Unique in the process, because the queue of results is shared.
static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static WAKE: Notify = Notify::const_new();

struct Operation<'js> {
    callback: Function<'js>,
    /// Values that must stay alive for the operation, such as its buffers.
    kept: Vec<Value<'js>>,
    /// An operation without a reference does not keep a script running.
    referenced: bool,
    continuation: Value<'js>,
}

/// The callbacks that wait for a result, in the order of their start.
#[derive(Default)]
struct Operations<'js>(RefCell<BTreeMap<u64, Operation<'js>>>);

js_state!(Operations);

pub(super) fn register(ctx: &Ctx<'_>) -> Result<()> {
    install(ctx, Operations::default())
}

fn results() -> MutexGuard<'static, Vec<(u64, Finish)>> {
    FINISHED.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Hands the result of one operation to the shell thread.
pub(crate) struct Completion(u64);

impl Completion {
    pub(crate) fn id(&self) -> u64 {
        self.0
    }

    pub(crate) fn finish(self, finish: Finish) {
        results().push((self.0, finish));
        WAKE.notify_one();
    }
}

/// Register a callback and get the handle that completes it.
pub(crate) fn begin<'js>(ctx: &Ctx<'js>, callback: Function<'js>, kept: Vec<Value<'js>>) -> Completion {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let operation = Operation { callback, kept, referenced: true, continuation: continuation::get(ctx) };
    state::<Operations>(ctx).0.borrow_mut().insert(id, operation);
    Completion(id)
}

/// Forget an operation. Its worker can still finish, but nothing hears of it.
pub(crate) fn abandon(ctx: &Ctx<'_>, id: u64) {
    state::<Operations>(ctx).0.borrow_mut().remove(&id);
}

/// Choose whether an operation keeps a script running.
pub(crate) fn set_referenced(ctx: &Ctx<'_>, id: u64, referenced: bool) {
    if let Some(operation) = state::<Operations>(ctx).0.borrow_mut().get_mut(&id) {
        operation.referenced = referenced;
    }
}

/// Run blocking work on a worker thread.
pub(crate) fn spawn_blocking<'js>(
    ctx: &Ctx<'js>,
    callback: Function<'js>,
    kept: Vec<Value<'js>>,
    work: impl FnOnce() -> Finish + Send + 'static,
) {
    let completion = begin(ctx, callback, kept);
    runtime::shared().spawn_blocking(move || completion.finish(work()));
}

/// Whether any work has yet to report back.
pub(super) fn is_waiting(ctx: &Ctx<'_>) -> bool {
    !state::<Operations>(ctx).0.borrow().is_empty()
}

pub(super) fn keep_script_alive(ctx: &Ctx<'_>) -> bool {
    state::<Operations>(ctx).0.borrow().values().any(|operation| operation.referenced)
}

/// Take the oldest result that belongs to this engine. Tests run several
/// engines in one process.
fn next_result<'js>(ctx: &Ctx<'js>) -> Option<(Operation<'js>, Finish)> {
    let state = state::<Operations>(ctx);
    let mut operations = state.0.borrow_mut();
    let mut results = results();
    let index = results.iter().position(|(id, _)| operations.contains_key(id))?;
    let (id, finish) = results.remove(index);
    Some((operations.remove(&id)?, finish))
}

/// Call the callbacks of finished work, oldest first. `after_callback` runs the
/// jobs of each callback and can stop the turn. Returns whether any ran.
pub(super) fn run_finished(ctx: &Ctx<'_>, after_callback: impl Fn() -> Result<bool>) -> Result<bool> {
    let mut ran = false;
    // A callback can finish other work. That work waits for the next turn.
    let ready = results().len();
    for _ in 0..ready {
        let Some((operation, finish)) = next_result(ctx) else { break };
        ran = true;
        let arguments = finish(ctx, &operation.kept)?;
        let call = || operation.callback.call::<_, ()>((Rest(arguments),));
        continuation::run_with(ctx, &operation.continuation, call)?;
        if !after_callback()? {
            break;
        }
    }
    Ok(ran)
}

/// Wait until some work reports back.
pub(super) async fn finished() {
    WAKE.notified().await;
}
