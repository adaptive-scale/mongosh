//! System error codes with the names, numbers and messages of libuv.

use std::io;

/// libuv's number for an error: the negated `errno`, or its own number where
/// the platform has none.
macro_rules! errors {
    ($($name:ident $own:literal $message:literal $(($($except:tt)+))?;)+) => {
        /// Number, name and message of each error.
        pub(crate) const ERRORS: &[(i32, &str, &str)] = &[
            $((
                {
                    #[cfg(all(unix $(, not($($except)+))?))]
                    { -libc::$name }
                    #[cfg(not(all(unix $(, not($($except)+))?)))]
                    { $own }
                },
                stringify!($name),
                $message,
            ),)+
            (-4094, "UNKNOWN", "unknown error"),
            (-4095, "EOF", "end of file"),
        ];
    };
}

errors! {
    E2BIG -4093 "argument list too long";
    EACCES -4092 "permission denied";
    EADDRINUSE -4091 "address already in use";
    EADDRNOTAVAIL -4090 "address not available";
    EAFNOSUPPORT -4089 "address family not supported";
    EAGAIN -4088 "resource temporarily unavailable";
    EALREADY -4084 "connection already in progress";
    EBADF -4083 "bad file descriptor";
    EBUSY -4082 "resource busy or locked";
    ECANCELED -4081 "operation canceled";
    ECHARSET -4080 "invalid Unicode character" (unix);
    ECONNABORTED -4079 "software caused connection abort";
    ECONNREFUSED -4078 "connection refused";
    ECONNRESET -4077 "connection reset by peer";
    EDESTADDRREQ -4076 "destination address required";
    EEXIST -4075 "file already exists";
    EFAULT -4074 "bad address in system call argument";
    EFBIG -4036 "file too large";
    EHOSTUNREACH -4073 "host is unreachable";
    EINTR -4072 "interrupted system call";
    EINVAL -4071 "invalid argument";
    EIO -4070 "i/o error";
    EISCONN -4069 "socket is already connected";
    EISDIR -4068 "illegal operation on a directory";
    ELOOP -4067 "too many symbolic links encountered";
    EMFILE -4066 "too many open files";
    EMSGSIZE -4065 "message too long";
    ENAMETOOLONG -4064 "name too long";
    ENETDOWN -4063 "network is down";
    ENETUNREACH -4062 "network is unreachable";
    ENFILE -4061 "file table overflow";
    ENOBUFS -4060 "no buffer space available";
    ENODEV -4059 "no such device";
    ENOENT -4058 "no such file or directory";
    ENOMEM -4057 "not enough memory";
    ENONET -4056 "machine is not on the network" (target_vendor = "apple");
    ENOPROTOOPT -4035 "protocol not available";
    ENOSPC -4055 "no space left on device";
    ENOSYS -4054 "function not implemented";
    ENOTCONN -4053 "socket is not connected";
    ENOTDIR -4052 "not a directory";
    ENOTEMPTY -4051 "directory not empty";
    ENOTSOCK -4050 "socket operation on non-socket";
    ENOTSUP -4049 "operation not supported on socket";
    EOVERFLOW -4026 "value too large for defined data type";
    EPERM -4048 "operation not permitted";
    EPIPE -4047 "broken pipe";
    EPROTO -4046 "protocol error";
    EPROTONOSUPPORT -4045 "protocol not supported";
    EPROTOTYPE -4044 "protocol wrong type for socket";
    ERANGE -4034 "result too large";
    EROFS -4043 "read-only file system";
    ESHUTDOWN -4042 "cannot send after transport endpoint shutdown";
    ESPIPE -4041 "invalid seek";
    ESRCH -4040 "no such process";
    ETIMEDOUT -4039 "connection timed out";
    ETXTBSY -4038 "text file is busy";
    EXDEV -4037 "cross-device link not permitted";
    ENXIO -4033 "no such device or address";
    EMLINK -4032 "too many links";
    EHOSTDOWN -4031 "host is down";
    EREMOTEIO -4030 "remote I/O error" (target_vendor = "apple");
    ENOTTY -4029 "inappropriate ioctl for device";
    EFTYPE -4028 "inappropriate file type or format" (not(target_vendor = "apple"));
    EILSEQ -4027 "illegal byte sequence";
    ESOCKTNOSUPPORT -4025 "socket type not supported";
    ENODATA -4024 "no data available";
    EUNATCH -4023 "protocol driver not attached" (target_vendor = "apple");
    ENOEXEC -4022 "exec format error";
}

/// libuv's number for an I/O error.
pub(crate) fn of(error: &io::Error) -> i32 {
    #[cfg(unix)]
    if let Some(code) = error.raw_os_error() {
        return -code;
    }
    use io::ErrorKind;
    let name = match error.kind() {
        ErrorKind::NotFound => "ENOENT",
        ErrorKind::PermissionDenied => "EPERM",
        ErrorKind::AlreadyExists => "EEXIST",
        ErrorKind::InvalidInput => "EINVAL",
        ErrorKind::NotADirectory => "ENOTDIR",
        ErrorKind::IsADirectory => "EISDIR",
        ErrorKind::DirectoryNotEmpty => "ENOTEMPTY",
        ErrorKind::ReadOnlyFilesystem => "EROFS",
        ErrorKind::StorageFull => "ENOSPC",
        ErrorKind::CrossesDevices => "EXDEV",
        ErrorKind::ResourceBusy => "EBUSY",
        ErrorKind::BrokenPipe => "EPIPE",
        ErrorKind::Unsupported => "ENOTSUP",
        _ => "UNKNOWN",
    };
    number(name)
}

/// The name and message of an error number.
pub(crate) fn describe(number: i32) -> (&'static str, &'static str) {
    ERRORS.iter().find(|error| error.0 == number).map_or(("UNKNOWN", "unknown error"), |error| (error.1, error.2))
}

/// The number of an error by name.
pub(crate) fn number(name: &str) -> i32 {
    ERRORS.iter().find(|error| error.1 == name).map_or(-4094, |error| error.0)
}

#[cfg(test)]
mod tests {
    use super::ERRORS;

    #[test]
    #[cfg(target_os = "linux")]
    fn numbers_match_the_ones_of_node_on_linux() {
        for (name, number) in [("ENOENT", -2), ("EFTYPE", -4028), ("ECHARSET", -4080), ("ENONET", -64)] {
            assert!(ERRORS.iter().any(|error| error.1 == name && error.0 == number), "{name}");
        }
    }
}
