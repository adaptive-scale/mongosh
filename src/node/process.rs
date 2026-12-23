//! The `process` object: the native half of `js/process.js`.

use std::{sync::LazyLock, time::Instant};

use rquickjs::{function::Opt, qjs, Ctx, Function, Object, Result, Value};

use super::{
    binding::{
        fs::{
            failure::{During, Failure},
            files,
        },
        functions,
    },
    builtin, errno, NodeState, PUBLIC_MODULES,
};
use crate::{
    js::{number::to_i32, state},
    process,
};

/// The version whose library files are in `vendor/node`.
const NODE_VERSION: &str = "24.24.0";

/// The clock starts with the engine, so `process.uptime()` covers the script.
static START: LazyLock<Instant> = LazyLock::new(Instant::now);

pub(super) fn platform() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    }
}

fn architecture() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        "x86" => "ia32",
        other => other,
    }
}

/// The properties that Node's library files read while they load.
pub(super) fn describe<'js>(ctx: &Ctx<'js>, process: &Object<'js>) -> Result<()> {
    let program = std::env::current_exe().map_or_default(|path| path.to_string_lossy().into_owned());
    let mut arguments = vec![program.clone(), program.clone()];
    arguments.extend(std::env::args_os().skip(1).map(|argument| argument.to_string_lossy().into_owned()));
    let versions = Object::new(ctx.clone())?;
    versions.set("node", NODE_VERSION)?;
    versions.set("mongo-sh", env!("CARGO_PKG_VERSION"))?;
    let release = Object::new(ctx.clone())?;
    release.set("name", "node")?;
    release.set("lts", "Krypton")?;
    process.set("version", format!("v{NODE_VERSION}"))?;
    process.set("versions", versions)?;
    process.set("arch", architecture())?;
    process.set("platform", platform())?;
    process.set("release", release)?;
    process.set("argv", arguments)?;
    process.set("execPath", program)?;
    process.set("pid", std::process::id())?;
    process.set("ppid", parent_id())?;
    process.set("env", environment(ctx.clone())?)
}

#[cfg(unix)]
fn parent_id() -> u32 {
    std::os::unix::process::parent_id()
}

#[cfg(not(unix))]
fn parent_id() -> u32 {
    0
}

fn environment(ctx: Ctx<'_>) -> Result<Object<'_>> {
    let output = Object::new(ctx)?;
    for (name, value) in std::env::vars_os() {
        output.set(name.to_string_lossy().into_owned(), value.to_string_lossy().into_owned())?;
    }
    Ok(output)
}

/// Returns the error, if any. The script throws it.
fn change_directory(directory: String) -> Option<Failure> {
    std::env::set_current_dir(&directory).between("chdir", process::cwd().as_ref(), directory.as_ref()).err()
}

/// The resident memory and the engine's own figures in bytes, in the order of
/// `process.memoryUsage()`.
fn memory(ctx: Ctx<'_>) -> Vec<f64> {
    let resident = sysinfo::get_current_pid().ok().and_then(|pid| {
        let mut system = sysinfo::System::new().ok()?;
        system.refresh_processes_specifics(
            sysinfo::ProcessesToUpdate::Some(&[pid]),
            false,
            sysinfo::ProcessRefreshKind::nothing().with_memory(),
        );
        Some(system.process(pid)?.memory())
    });
    let mut usage = std::mem::MaybeUninit::<qjs::JSMemoryUsage>::uninit();
    // SAFETY: the call fills in the whole structure for the live runtime.
    let usage = unsafe {
        qjs::JS_ComputeMemoryUsage(qjs::JS_GetRuntime(ctx.as_raw().as_ptr()), usage.as_mut_ptr());
        usage.assume_init()
    };
    vec![resident.unwrap_or_default() as f64, usage.malloc_size as f64, usage.memory_used_size as f64, 0.0, 0.0]
}

/// The memory that this process can still use, and the limit on it or zero.
fn system_memory() -> (u64, u64) {
    let Ok(mut system) = sysinfo::System::new() else { return (0, 0) };
    system.refresh_memory();
    match system.cgroup_limits() {
        Some(limits) if limits.total_memory < system.total_memory() => (limits.free_memory, limits.total_memory),
        _ => (system.available_memory(), 0),
    }
}

/// The figures of `process.resourceUsage()` in its order. Times are in
/// microseconds.
fn resources() -> Vec<f64> {
    #[cfg(unix)]
    {
        let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
        // SAFETY: the call only writes to the structure.
        if unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) } == 0 {
            // SAFETY: the call filled in the structure, because it succeeded.
            let usage = unsafe { usage.assume_init() };
            let time = |time: libc::timeval| time.tv_sec as f64 * 1e6 + time.tv_usec as f64;
            // macOS counts bytes instead of kilobytes.
            let unit = if cfg!(target_os = "macos") { 1024 } else { 1 };
            let counts = [
                usage.ru_maxrss / unit,
                usage.ru_ixrss,
                usage.ru_idrss,
                usage.ru_isrss,
                usage.ru_minflt,
                usage.ru_majflt,
                usage.ru_nswap,
                usage.ru_inblock,
                usage.ru_oublock,
                usage.ru_msgsnd,
                usage.ru_msgrcv,
                usage.ru_nsignals,
                usage.ru_nvcsw,
                usage.ru_nivcsw,
            ];
            let times = [time(usage.ru_utime), time(usage.ru_stime)];
            return times.into_iter().chain(counts.into_iter().map(|count| count as f64)).collect();
        }
    }
    vec![0.0; 16]
}

fn write(fd: i32, chunk: Value<'_>) -> Result<()> {
    process::write_bytes(&super::bytes::to_vec(&chunk)?, fd == 2);
    Ok(())
}

/// The columns and rows of the terminal.
fn terminal_size() -> Vec<u16> {
    #[cfg(unix)]
    {
        let mut size = std::mem::MaybeUninit::<libc::winsize>::zeroed();
        // SAFETY: the call only writes to this structure, which is valid when zeroed.
        let (status, size) = unsafe { (libc::ioctl(1, libc::TIOCGWINSZ, size.as_mut_ptr()), size.assume_init()) };
        if status == 0 && size.ws_col > 0 {
            return vec![size.ws_col, size.ws_row];
        }
    }
    vec![80, 24]
}

#[allow(clippy::useless_conversion, reason = "macOS uses 16 bits for modes")]
fn umask(mask: Opt<Option<u32>>) -> u32 {
    #[cfg(unix)]
    {
        // SAFETY: the call always succeeds. Reading the mask means setting it twice.
        let previous = unsafe { libc::umask(mask.0.flatten().unwrap_or(0) as libc::mode_t) };
        if mask.0.flatten().is_none() {
            // SAFETY: as above.
            unsafe { libc::umask(previous) };
        }
        previous.into()
    }
    #[cfg(not(unix))]
    {
        let _ = mask;
        0
    }
}

/// Send a signal. Returns 0 or libuv's error number.
pub(super) fn kill(pid: i32, signal: i32) -> i32 {
    #[cfg(unix)]
    {
        // SAFETY: the call takes and returns only numbers.
        if unsafe { libc::kill(pid, signal) } == 0 {
            return 0;
        }
        errno::of(&std::io::Error::last_os_error())
    }
    #[cfg(not(unix))]
    {
        let Ok(mut system) = sysinfo::System::new() else { return errno::number("ENOSYS") };
        let pid = sysinfo::Pid::from_u32(pid as u32);
        system.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[pid]), false);
        match system.process(pid) {
            None => errno::number("ESRCH"),
            Some(process) if signal == 0 || process.kill() => 0,
            Some(_) => errno::number("EPERM"),
        }
    }
}

/// `internalBinding('process_methods')`, which Node's own wrappers use.
pub(super) fn methods<'js>(ctx: &Ctx<'js>, binding: &Object<'js>) -> Result<()> {
    functions!(ctx, binding;
        "time" => || {
            let elapsed = START.elapsed();
            vec![elapsed.as_secs(), u64::from(elapsed.subsec_nanos())]
        };
        "memory" => memory;
        "availableMemory" => || system_memory().0 as f64;
        "constrainedMemory" => || system_memory().1 as f64;
        "resources" => resources;
        "uptime" => || START.elapsed().as_secs_f64();
        "cwd" => process::cwd;
        "changeDirectory" => change_directory;
        "umask" => umask;
        "_kill" => kill;
        "abort" => || -> () { std::process::abort() };
        "reallyExit" => |code: f64| -> () { process::exit_process(to_i32(code % 256.0)) };
    );
    Ok(())
}

/// `process.getBuiltinModule()`: a module by name, or undefined.
fn public_builtin(ctx: Ctx<'_>, id: String) -> Result<Value<'_>> {
    let name = id.strip_prefix("node:").unwrap_or(&id);
    if PUBLIC_MODULES.contains(&name) {
        builtin(&ctx, name)
    } else {
        Ok(Value::new_undefined(ctx))
    }
}

/// Finish the shell's `process` object. `realm` is the loader for builtins.
pub(super) fn complete<'js>(ctx: &Ctx<'js>, process: Object<'js>, realm: Object<'js>) -> Result<()> {
    let functions = Object::new(ctx.clone())?;
    functions!(ctx, functions;
        "write" => write;
        "isTerminal" => files::is_terminal;
        "terminalSize" => terminal_size;
        "builtin" => public_builtin;
    );
    let complete = super::script(ctx, "process")?;
    let emit_exit: Function = complete.call((functions, process, realm))?;
    state::<NodeState>(ctx).emit_exit.get_or_init(|| emit_exit);
    Ok(())
}

/// Call the `exit` listeners of a script. Does nothing when no script used
/// Node's `process`.
pub(crate) fn emit_exit(ctx: &Ctx<'_>, code: i32) -> Result<()> {
    let emit = state::<NodeState>(ctx).emit_exit.get().cloned();
    emit.map_or(Ok(()), |emit| emit.call((code,)))
}

/// The time since the engine started.
pub(super) fn milliseconds() -> f64 {
    START.elapsed().as_secs_f64() * 1e3
}

/// When the engine started, in microseconds since the epoch.
pub(super) fn origin() -> f64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    now.saturating_sub(START.elapsed()).as_micros() as f64
}

pub(super) fn start_clock() {
    LazyLock::force(&START);
}
