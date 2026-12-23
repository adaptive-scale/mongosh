//! How to start a program, and how it ended.

use std::{
    io,
    path::PathBuf,
    process::{ExitStatus, Stdio},
};

use rquickjs::{Object, Result, Value};
use tokio::process::{Child, Command};

use super::super::fs::files;
use crate::js::number::to_i32;

/// What a child gets for one of its three standard streams.
enum Stream {
    Ignore,
    Pipe,
    Descriptor(i32),
}

pub(super) struct Program {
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
    pub(super) fn read(options: &Object<'_>) -> Result<Self> {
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

    /// Set the arguments, and what depends on the operating system.
    #[cfg(unix)]
    fn configure(&self, command: &mut Command) {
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

    /// Set the arguments, and what depends on the operating system.
    #[cfg(windows)]
    fn configure(&self, command: &mut Command) {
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

    pub(super) fn start(&self) -> io::Result<Child> {
        let mut command = Command::new(&self.file);
        self.configure(&mut command);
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
pub(super) struct Exit {
    pub(super) code: Option<f64>,
    pub(super) signal: Option<i32>,
}

impl Exit {
    /// `sent` is the signal that ended the process on systems without signals.
    pub(super) fn new(status: io::Result<ExitStatus>, sent: Option<i32>) -> Self {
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
