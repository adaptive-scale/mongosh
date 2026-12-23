//! Failed system calls and their JavaScript errors.

use std::{
    fmt::Write,
    io,
    path::{Path, PathBuf},
};

use rquickjs::{Constructor, Ctx, IntoJs, Object, Result, Value};

use crate::{js::Builtin, node::errno};

/// A failed system call, before it becomes a JavaScript error.
#[derive(Debug)]
pub(in crate::node) struct Failure {
    code: i32,
    syscall: &'static str,
    path: Option<PathBuf>,
    target: Option<PathBuf>,
}

/// Add the system call and the paths to an I/O result.
pub(in crate::node) trait During<T> {
    fn during(self, syscall: &'static str) -> std::result::Result<T, Failure>;
    fn on(self, syscall: &'static str, path: &Path) -> std::result::Result<T, Failure>;
    fn between(self, syscall: &'static str, path: &Path, target: &Path) -> std::result::Result<T, Failure>;
}

impl<T> During<T> for io::Result<T> {
    fn during(self, syscall: &'static str) -> std::result::Result<T, Failure> {
        self.map_err(|error| Failure { code: errno::of(&error), syscall, path: None, target: None })
    }

    fn on(self, syscall: &'static str, path: &Path) -> std::result::Result<T, Failure> {
        self.during(syscall).map_err(|failure| Failure { path: Some(path.to_owned()), ..failure })
    }

    fn between(self, syscall: &'static str, path: &Path, target: &Path) -> std::result::Result<T, Failure> {
        self.on(syscall, path).map_err(|failure| Failure { target: Some(target.to_owned()), ..failure })
    }
}

impl<'js> IntoJs<'js> for Failure {
    /// The error that Node.js throws for this failure.
    fn into_js(self, ctx: &Ctx<'js>) -> Result<Value<'js>> {
        let (name, reason) = errno::describe(self.code);
        let text = |path: PathBuf| path.to_string_lossy().into_owned();
        let (path, target) = (self.path.map(text), self.target.map(text));
        let mut message = format!("{name}: {reason}, {}", self.syscall);
        if let Some(path) = &path {
            let _ = write!(message, " '{path}'");
        }
        if let Some(target) = &target {
            let _ = write!(message, " -> '{target}'");
        }
        let error: Object = Builtin::Error.get::<Constructor>(ctx)?.construct((message,))?;
        error.set("errno", self.code)?;
        error.set("code", name)?;
        error.set("syscall", self.syscall)?;
        if let Some(path) = path {
            error.set("path", path)?;
        }
        if let Some(target) = target {
            error.set("dest", target)?;
        }
        error.into_js(ctx)
    }
}
