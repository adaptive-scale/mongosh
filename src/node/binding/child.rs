//! `internalBinding('process_wrap')`, `'pipe_wrap'` and `'spawn_sync'`: child
//! processes and the pipes to them.

use std::{io, sync::mpsc::SyncSender, time::Duration};

use rquickjs::{Array, Class, Ctx, Function, IntoJs, Object, Result, Value};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::Child,
    sync::mpsc,
};

use super::{functions, plain_class};
use crate::{
    js::{
        number::{to_u64, to_usize},
        object,
    },
    node::{bytes, errno, process},
    runtime,
    scheduler::pending,
};

mod pipe;
mod program;

use pipe::{ChildPipe, End};
use program::{Exit, Program};

/// How much to read from a pipe at once.
const CHUNK: usize = 64 * 1024;

/// Signal a child that has not been waited for, so its id is still its own.
fn signal(child: &mut Child, signal: i32) -> i32 {
    match child.id() {
        Some(id) => process::kill(id.cast_signed(), signal),
        None => errno::number("ESRCH"),
    }
}

struct Kill {
    signal: i32,
    reply: SyncSender<i32>,
}

/// Wait for the child, and pass signals to it until it ends.
async fn supervise(mut child: Child, mut requests: mpsc::UnboundedReceiver<Kill>) -> Exit {
    let mut sent = None;
    loop {
        tokio::select! {
            status = child.wait() => return Exit::new(status, sent),
            // The sender may be gone while the child still runs.
            Some(Kill { signal: number, reply }) = requests.recv() => {
                let result = signal(&mut child, number);
                if result == 0 && number != 0 {
                    sent = Some(number);
                }
                let _ = reply.send(result);
            }
        }
    }
}

struct RunningProcess(mpsc::UnboundedSender<Kill>);
plain_class!(RunningProcess, Readable);

/// Start a program. Returns libuv's number for the error, or its id and pipes.
fn spawn<'js>(ctx: Ctx<'js>, options: Object<'js>, on_exit: Function<'js>) -> Result<Value<'js>> {
    let program = Program::read(&options)?;
    let _runtime = runtime::shared().enter();
    let mut child = match program.start() {
        Ok(child) => child,
        Err(error) => return errno::of(&error).into_js(&ctx),
    };
    let (sender, requests) = mpsc::unbounded_channel();
    let pipes = Array::new(ctx.clone())?;
    pipes.set(0, ChildPipe::create(&ctx, child.stdin.take().map(End::Write))?)?;
    pipes.set(1, ChildPipe::create(&ctx, child.stdout.take().map(|pipe| End::Read(Box::new(pipe))))?)?;
    pipes.set(2, ChildPipe::create(&ctx, child.stderr.take().map(|pipe| End::Read(Box::new(pipe))))?)?;
    let completion = pending::begin(&ctx, on_exit, Vec::new());
    let result = object!(ctx;
        "pid" => child.id(),
        "process" => Class::instance(ctx.clone(), RunningProcess(sender))?,
        "operation" => completion.id() as f64,
        "pipes" => pipes,
    );
    runtime::shared().spawn(async move {
        let exit = supervise(child, requests).await;
        completion.finish(pending::finish(move |ctx, _| {
            Ok(vec![exit.code.unwrap_or_default().into_js(ctx)?, exit.signal.into_js(ctx)?])
        }));
    });
    result.into_js(&ctx)
}

fn kill(process: Class<'_, RunningProcess>, signal: i32) -> Result<i32> {
    let (reply, answer) = std::sync::mpsc::sync_channel(1);
    // Both ends are gone once the process has ended.
    let sent = process.try_borrow()?.0.send(Kill { signal, reply }).is_ok();
    Ok(sent.then(|| answer.recv().ok()).flatten().unwrap_or_else(|| errno::number("ESRCH")))
}

/// Read a stream to its end, or fail once all of it exceeds the limit.
async fn collect(
    source: Option<impl AsyncRead + Unpin>,
    output: &mut Vec<u8>,
    limit: usize,
) -> std::result::Result<(), i32> {
    let Some(mut source) = source else { return Ok(()) };
    loop {
        output.reserve(CHUNK);
        match source.read_buf(output).await {
            Ok(0) => return Ok(()),
            Ok(_) if output.len() > limit => return Err(errno::number("ENOBUFS")),
            Ok(_) => {}
            Err(error) => return Err(errno::of(&error)),
        }
    }
}

struct Finished {
    id: Option<u32>,
    exit: Exit,
    output: Vec<u8>,
    errors: Vec<u8>,
    failure: Option<i32>,
}

struct Limits {
    timeout: Option<Duration>,
    output: usize,
    signal: i32,
}

async fn run(program: &Program, input: Option<Vec<u8>>, limits: Limits) -> io::Result<Finished> {
    let mut child = program.start()?;
    let id = child.id();
    let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    let (mut output, mut errors) = (Vec::new(), Vec::new());
    let result = {
        let feed = async {
            if let (Some(mut stdin), Some(input)) = (stdin, input) {
                // A child may exit without reading all of its input.
                let _ = stdin.write_all(&input).await;
            }
            Ok(())
        };
        let exited = async { child.wait().await.map(|_| ()).map_err(|error| errno::of(&error)) };
        let work = async {
            tokio::try_join!(
                feed,
                collect(stdout, &mut output, limits.output),
                collect(stderr, &mut errors, limits.output),
                exited,
            )
        };
        let deadline = async {
            match limits.timeout {
                Some(timeout) => tokio::time::sleep(timeout).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            result = work => result.map(|_| ()),
            () = deadline => Err(errno::number("ETIMEDOUT")),
        }
    };
    let failure = result.err();
    let mut sent = None;
    if failure.is_some() && signal(&mut child, limits.signal) == 0 {
        sent = Some(limits.signal);
    }
    let exit = Exit::new(child.wait().await, sent);
    Ok(Finished { id, exit, output, errors, failure })
}

fn spawn_sync<'js>(ctx: Ctx<'js>, options: Object<'js>) -> Result<Object<'js>> {
    let program = Program::read(&options)?;
    let input = options.get::<_, Option<Value>>("input")?.map(|input| bytes::to_vec(&input)).transpose()?;
    let limits = Limits {
        timeout: options
            .get::<_, Option<f64>>("timeout")?
            .filter(|timeout| *timeout > 0.0)
            .and_then(|timeout| Duration::try_from_secs_f64(timeout / 1000.0).ok()),
        output: match options.get::<_, Option<f64>>("maxBuffer")? {
            Some(limit) if limit > 0.0 => to_usize(limit),
            _ => usize::MAX,
        },
        signal: options.get::<_, Option<i32>>("killSignal")?.filter(|signal| *signal > 0).unwrap_or(15),
    };
    let finished = runtime::block_on(run(&program, input, limits)).map_err(|_| runtime::throw_interrupted(&ctx))?;
    Ok(match finished {
        Err(error) => object!(ctx; "error" => errno::of(&error)),
        Ok(finished) => object!(ctx;
            "pid" => finished.id,
            "status" => finished.exit.code,
            "signal" => finished.exit.signal,
            "error" => finished.failure,
            "output" => bytes::array(&ctx, finished.output)?,
            "errors" => bytes::array(&ctx, finished.errors)?,
        ),
    })
}

pub(super) fn processes<'js>(ctx: &Ctx<'js>, binding: &Object<'js>) -> Result<()> {
    functions!(ctx, binding;
        "spawn" => spawn;
        "spawnSync" => spawn_sync;
        "kill" => kill;
        "setReferenced" => |ctx: Ctx<'js>, id: f64, referenced: bool| pending::set_referenced(&ctx, to_u64(id), referenced);
        "read" => |ctx: Ctx<'js>, pipe: Class<'js, ChildPipe>, callback: Function<'js>| {
            Ok::<_, rquickjs::Error>(pipe.try_borrow()?.transfer(&ctx, callback, None))
        };
        "write" => |ctx: Ctx<'js>, pipe: Class<'js, ChildPipe>, data: Value<'js>, callback: Function<'js>| {
            let data = bytes::to_vec(&data)?;
            Ok::<_, rquickjs::Error>(pipe.try_borrow()?.transfer(&ctx, callback, Some(data)))
        };
        "close" => |pipe: Class<'js, ChildPipe>| -> Result<()> {
            pipe.try_borrow()?.close();
            Ok(())
        };
    );
    Ok(())
}
