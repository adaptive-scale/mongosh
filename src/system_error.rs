//! Failed system calls, with the messages and JavaScript errors of Node.js.

use std::{
    fmt,
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
};

use rquickjs::{Ctx, IntoJs, Object, Result, Value};

use crate::js::Builtin;

pub(crate) mod errno;

/// A failed system call, before it becomes a JavaScript error.
#[derive(Debug)]
pub(crate) struct SystemError {
    code: i32,
    syscall: &'static str,
    path: Option<PathBuf>,
    target: Option<PathBuf>,
}

/// Add the system call and the paths to an I/O result.
pub(crate) trait During<T> {
    fn during(self, syscall: &'static str) -> std::result::Result<T, SystemError>;
    fn on(self, syscall: &'static str, path: &Path) -> std::result::Result<T, SystemError>;
    fn between(self, syscall: &'static str, path: &Path, target: &Path) -> std::result::Result<T, SystemError>;
}

impl<T> During<T> for io::Result<T> {
    fn during(self, syscall: &'static str) -> std::result::Result<T, SystemError> {
        self.map_err(|error| SystemError { code: errno::of(&error), syscall, path: None, target: None })
    }

    fn on(self, syscall: &'static str, path: &Path) -> std::result::Result<T, SystemError> {
        self.during(syscall).map_err(|error| SystemError { path: Some(path.to_owned()), ..error })
    }

    fn between(self, syscall: &'static str, path: &Path, target: &Path) -> std::result::Result<T, SystemError> {
        self.on(syscall, path).map_err(|error| SystemError { target: Some(target.to_owned()), ..error })
    }
}

impl fmt::Display for SystemError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (name, reason) = errno::describe(self.code);
        write!(f, "{name}: {reason}, {}", self.syscall)?;
        if let Some(path) = &self.path {
            write!(f, " '{}'", path.display())?;
        }
        if let Some(target) = &self.target {
            write!(f, " -> '{}'", target.display())?;
        }
        Ok(())
    }
}

impl<'js> IntoJs<'js> for SystemError {
    /// The error that Node.js throws for this failure.
    fn into_js(self, ctx: &Ctx<'js>) -> Result<Value<'js>> {
        let error: Object = Builtin::Error.construct(ctx, (self.to_string(),))?;
        error.set("errno", self.code)?;
        error.set("code", errno::describe(self.code).0)?;
        error.set("syscall", self.syscall)?;
        if let Some(path) = &self.path {
            error.set("path", path.to_string_lossy().as_ref())?;
        }
        if let Some(target) = &self.target {
            error.set("dest", target.to_string_lossy().as_ref())?;
        }
        error.into_js(ctx)
    }
}

impl SystemError {
    pub(crate) fn new(error: &io::Error, syscall: &'static str, path: &Path) -> Self {
        Self { code: errno::of(error), syscall, path: Some(path.to_owned()), target: None }
    }

    pub(crate) fn throw(self, ctx: &Ctx<'_>) -> rquickjs::Error {
        self.into_js(ctx).map_or_else(|error| error, |error| ctx.throw(error))
    }
}

/// Read a whole file.
pub(crate) fn read_file(path: &Path) -> std::result::Result<Vec<u8>, SystemError> {
    let mut contents = Vec::new();
    File::open(path).on("open", path)?.read_to_end(&mut contents).during("read")?;
    Ok(contents)
}
