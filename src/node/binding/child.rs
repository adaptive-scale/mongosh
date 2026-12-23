//! `internalBinding('process_wrap')`, `'pipe_wrap'` and `'spawn_sync'`: child
//! processes and the pipes to them.

use std::{
    io,
    path::PathBuf,
    process::{ExitStatus, Stdio},
    sync::{mpsc::SyncSender, Arc},
    time::Duration,
};

use rquickjs::{Array, Class, Ctx, Function, IntoJs, Object, Result, Value};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::{Child, ChildStdin, Command},
    sync::{mpsc, watch, Mutex},
};

use super::{
    fs::{code_of, files},
    functions, plain_class,
};
use crate::{
    js::{
        number::{to_i32, to_u64, to_usize},
        object,
    },
    node::{bytes, errno, process},
    runtime,
    scheduler::pending,
};

const CHUNK: usize = 64 * 1024;

/// What a child gets for one of its three standard streams.
enum Stream {
    Ignore,
    Pipe,
    Descriptor(i32),
}

struct Program {
    file: String,
    /// The first one is the name that the program sees for itself.
    arguments: Vec<String>,
    directory: Option<PathBuf>,
    environment: Option<Vec<String>>,
    streams: Vec<Stream>,
    detached: bool,
    #[cfg_attr(unix, expect(dead_code, reason = "Windows only"))]
    hide_window: bool,
    #[cfg_attr(unix, expect(dead_code, reason = "Windows only"))]
    verbatim: bool,
    #[cfg_attr(windows, expect(dead_code, reason = "Unix only"))]
    user: Option<u32>,
    #[cfg_attr(windows, expect(dead_code, reason = "Unix only"))]
    group: Option<u32>,
}

impl Program {
    fn read(options: &Object<'_>) -> Result<Self> {
        let flag = |name: &str| Ok::<_, rquickjs::Error>(options.get::<_, Option<bool>>(name)?.unwrap_or_default());
        let mut streams = Vec::new();
        for stream in options.get::<_, Vec<Value>>("streams")? {
            streams.push(match stream.as_number() {
                Some(descriptor) => Stream::Descriptor(to_i32(descriptor)),
                None if stream.get::<String>()? == "pipe" => Stream::Pipe,
                None => Stream::Ignore,
            });
        }
        Ok(Self {
            file: options.get("file")?,
            arguments: options.get::<_, Option<_>>("args")?.unwrap_or_default(),
            directory: options.get::<_, Option<String>>("cwd")?.map(PathBuf::from),
            environment: options.get("envPairs")?,
            streams,
            detached: flag("detached")?,
            hide_window: flag("windowsHide")?,
            verbatim: flag("windowsVerbatimArguments")?,
            user: options.get("uid")?,
            group: options.get("gid")?,
        })
    }

    fn start(&self) -> io::Result<Child> {
        let mut command = Command::new(&self.file);
        #[cfg(unix)]
        {
            if let Some(name) = self.arguments.first() {
                command.arg0(name);
            }
            command.args(self.arguments.iter().skip(1));
            if let Some(user) = self.user {
                command.uid(user);
            }
            if let Some(group) = self.group {
                command.gid(group);
            }
            if self.detached {
                // SAFETY: the new process leads its own session. `setsid` is safe to
                // call between fork and exec, and touches no memory.
                unsafe {
                    command.pre_exec(|| if libc::setsid() < 0 { Err(io::Error::last_os_error()) } else { Ok(()) });
                }
            }
        }
        #[cfg(windows)]
        {
            const DETACHED_PROCESS: u32 = 0x8;
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x200;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            for argument in self.arguments.iter().skip(1) {
                if self.verbatim {
                    command.raw_arg(argument);
                } else {
                    command.arg(argument);
                }
            }
            command.creation_flags(match (self.detached, self.hide_window) {
                (true, _) => DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP,
                (false, true) => CREATE_NO_WINDOW,
                (false, false) => 0,
            });
        }
        if let Some(directory) = &self.directory {
            command.current_dir(directory);
        }
        if let Some(environment) = &self.environment {
            command.env_clear();
            // On Windows, a name can start with `=`.
            command.envs(environment.iter().filter_map(|pair| {
                let split = pair.char_indices().skip(1).find(|(_, unit)| *unit == '=')?.0;
                Some((&pair[..split], &pair[split + 1..]))
            }));
        }
        let mut streams = self.streams.iter().map(|stream| match stream {
            Stream::Ignore => Ok(Stdio::null()),
            Stream::Pipe => Ok(Stdio::piped()),
            Stream::Descriptor(descriptor) => files::with(*descriptor, std::fs::File::try_clone).map(Stdio::from),
        });
        let mut next = || streams.next().unwrap_or_else(|| Ok(Stdio::null()));
        command.stdin(next()?).stdout(next()?).stderr(next()?);
        command.spawn()
    }
}

/// The code or the signal that ended a process.
#[derive(Clone, Copy)]
struct Exit {
    code: Option<f64>,
    signal: Option<i32>,
}

impl Exit {
    /// `sent` is the signal that ended the process on systems without signals.
    fn new(status: io::Result<ExitStatus>, sent: Option<i32>) -> Self {
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            let _ = sent;
            let status = status.ok();
            Self {
                code: status.and_then(|status| status.code()).map(f64::from),
                signal: status.and_then(|status| status.signal()),
            }
        }
        #[cfg(not(unix))]
        {
            let code = status.ok().and_then(|status| status.code()).map(|code| f64::from(code as u32));
            Self { code: if sent.is_some() { None } else { code }, signal: sent }
        }
    }
}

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

enum End {
    Read(Box<dyn AsyncRead + Send + Unpin>),
    Write(ChildStdin),
}

/// Our end of a pipe to a child.
struct ChildPipe {
    end: Arc<Mutex<Option<End>>>,
    closed: watch::Sender<bool>,
}
plain_class!(ChildPipe, Readable);

impl ChildPipe {
    fn create<'js>(ctx: &Ctx<'js>, end: Option<End>) -> Result<Value<'js>> {
        let Some(end) = end else { return Ok(Value::new_null(ctx.clone())) };
        let pipe = Self { end: Arc::new(Mutex::new(Some(end))), closed: watch::Sender::new(false) };
        Class::instance(ctx.clone(), pipe)?.into_js(ctx)
    }

    /// Run one transfer in the background until it ends or the pipe closes,
    /// and then call `callback(status, bytes)`. Returns the id of the operation.
    fn transfer<'js>(&self, ctx: &Ctx<'js>, callback: Function<'js>, data: Option<Vec<u8>>) -> u64 {
        let completion = pending::begin(ctx, callback, Vec::new());
        let id = completion.id();
        let end = self.end.clone();
        let mut closed = self.closed.subscribe();
        runtime::shared().spawn(async move {
            let work = async {
                match (end.lock().await.as_mut(), data) {
                    (Some(End::Read(source)), None) => {
                        let mut chunk = vec![0; CHUNK];
                        let count = source.read(&mut chunk).await?;
                        chunk.truncate(count);
                        Ok(chunk)
                    }
                    (Some(End::Write(target)), Some(data)) => {
                        target.write_all(&data).await?;
                        target.flush().await.map(|()| Vec::new())
                    }
                    _ => Err(io::Error::from(io::ErrorKind::BrokenPipe)),
                }
            };
            let outcome = tokio::select! {
                biased;
                _ = closed.wait_for(|closed| *closed) => Err(errno::number("ECANCELED")),
                outcome = work => outcome.map_err(|error| code_of(&error)),
            };
            completion.finish(pending::finish(move |ctx, _| {
                Ok(match outcome {
                    Ok(chunk) => vec![0.into_js(ctx)?, bytes::array(ctx, chunk)?.into_value()],
                    Err(code) => vec![code.into_js(ctx)?],
                })
            }));
        });
        id
    }

    fn close(&self) {
        self.closed.send_replace(true);
        let end = self.end.clone();
        // A transfer that is stopping may still hold the pipe for a moment.
        runtime::shared().spawn(async move { *end.lock().await = None });
    }
}

/// Start a program. Returns libuv's number for the error, or its id and pipes.
fn spawn<'js>(ctx: Ctx<'js>, options: Object<'js>, on_exit: Function<'js>) -> Result<Value<'js>> {
    let program = Program::read(&options)?;
    let _runtime = runtime::shared().enter();
    let mut child = match program.start() {
        Ok(child) => child,
        Err(error) => return code_of(&error).into_js(&ctx),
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
            Err(error) => return Err(code_of(&error)),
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
        let exited = async { child.wait().await.map(|_| ()).map_err(|error| code_of(&error)) };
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
        Err(error) => object!(ctx; "error" => code_of(&error)),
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
