//! The parts of `internalBinding('constants')` and `internalBinding('uv')`
//! that depend on the platform.

use rquickjs::{convert::List, Ctx, Object, Result};

use super::functions;
use crate::node::errno::ERRORS;

#[cfg(unix)]
macro_rules! numbers {
    ($object:expr; $($(#[$attribute:meta])* $name:ident)+) => {
        $($(#[$attribute])* $object.set(stringify!($name), libc::$name as i32)?;)+
    };
}

pub(super) fn uv<'js>(ctx: &Ctx<'js>, binding: &Object<'js>) -> Result<()> {
    for (number, name, _) in ERRORS {
        binding.set(format!("UV_{name}"), *number)?;
    }
    functions!(ctx, binding; "errors" => || {
        ERRORS.iter().map(|&(number, name, message)| List((number, name, message))).collect::<Vec<_>>()
    };);
    Ok(())
}

/// Join the native values with the ones that every platform shares.
pub(super) fn merged<'js>(ctx: &Ctx<'js>, native: Object<'js>) -> Result<Object<'js>> {
    constants(ctx, &native)?;
    let merge = crate::node::script(ctx, "constants")?;
    merge.call((native, cfg!(windows)))
}

#[cfg(unix)]
fn constants<'js>(ctx: &Ctx<'js>, binding: &Object<'js>) -> Result<()> {
    let signals = Object::new(ctx.clone())?;
    numbers!(signals; SIGHUP SIGINT SIGQUIT SIGILL SIGTRAP SIGABRT SIGIOT SIGBUS SIGFPE SIGKILL SIGUSR1 SIGSEGV
        SIGUSR2 SIGPIPE SIGALRM SIGTERM SIGCHLD #[cfg(target_os = "linux")] SIGSTKFLT SIGCONT SIGSTOP SIGTSTP
        SIGTTIN SIGTTOU SIGURG SIGXCPU SIGXFSZ SIGVTALRM SIGPROF SIGWINCH SIGIO #[cfg(target_os = "linux")] SIGPOLL
        #[cfg(target_os = "linux")] SIGPWR #[cfg(target_vendor = "apple")] SIGINFO SIGSYS);
    binding.set("signals", signals)?;

    let errno = Object::new(ctx.clone())?;
    numbers!(errno; E2BIG EACCES EADDRINUSE EADDRNOTAVAIL EAFNOSUPPORT EAGAIN EALREADY EBADF EBADMSG EBUSY ECANCELED
        ECHILD ECONNABORTED ECONNREFUSED ECONNRESET EDEADLK EDESTADDRREQ EDOM EDQUOT EEXIST EFAULT EFBIG EHOSTUNREACH
        EIDRM EILSEQ EINPROGRESS EINTR EINVAL EIO EISCONN EISDIR ELOOP EMFILE EMLINK EMSGSIZE EMULTIHOP ENAMETOOLONG
        ENETDOWN ENETRESET ENETUNREACH ENFILE ENOBUFS ENODATA ENODEV ENOENT ENOEXEC ENOLCK ENOLINK ENOMEM ENOMSG
        ENOPROTOOPT ENOSPC ENOSR ENOSTR ENOSYS ENOTCONN ENOTDIR ENOTEMPTY ENOTSOCK ENOTSUP ENOTTY ENXIO EOPNOTSUPP
        EOVERFLOW EPERM EPIPE EPROTO EPROTONOSUPPORT EPROTOTYPE ERANGE EROFS ESPIPE ESRCH ESTALE ETIME ETIMEDOUT
        ETXTBSY EWOULDBLOCK EXDEV);
    binding.set("errno", errno)?;

    let dlopen = Object::new(ctx.clone())?;
    numbers!(dlopen; RTLD_LAZY RTLD_NOW RTLD_GLOBAL RTLD_LOCAL
        #[cfg(all(target_os = "linux", target_env = "gnu"))] RTLD_DEEPBIND);
    binding.set("dlopen", dlopen)?;

    let open = Object::new(ctx.clone())?;
    numbers!(open; O_CREAT O_EXCL O_NOCTTY O_TRUNC O_APPEND O_DIRECTORY #[cfg(target_os = "linux")] O_NOATIME
        O_NOFOLLOW O_SYNC O_DSYNC #[cfg(target_vendor = "apple")] O_SYMLINK #[cfg(target_os = "linux")] O_DIRECT
        O_NONBLOCK);
    binding.set("open", open)
}

#[cfg(windows)]
fn constants<'js>(ctx: &Ctx<'js>, binding: &Object<'js>) -> Result<()> {
    let set = |name: &str, values: &[(&str, i32)]| -> Result<()> {
        let object = Object::new(ctx.clone())?;
        for &(name, value) in values {
            object.set(name, value)?;
        }
        binding.set(name, object)
    };
    set(
        "signals",
        &[
            ("SIGHUP", 1),
            ("SIGINT", 2),
            ("SIGILL", 4),
            ("SIGABRT", 22),
            ("SIGFPE", 8),
            ("SIGKILL", 9),
            ("SIGSEGV", 11),
            ("SIGTERM", 15),
            ("SIGBREAK", 21),
            ("SIGWINCH", 28),
        ],
    )?;
    set("errno", &[])?;
    set("dlopen", &[])?;
    set("open", &[("O_CREAT", 0x100), ("O_EXCL", 0x400), ("O_TRUNC", 0x200), ("O_APPEND", 8)])
}
