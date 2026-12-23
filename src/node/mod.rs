//! Node.js modules for scripts.
//!
//! Node's own library files run unchanged on QuickJS (`sources`). They reach
//! the system through `internalBinding`, which `binding` implements in Rust.
//! Nothing here runs until a script first uses a Node.js API.

use std::{cell::OnceCell, ffi::CString};

use rquickjs::{qjs, Ctx, Exception, Function, Object, Result, Value};

use crate::js::{js_state, object, state};

mod binding;
mod bytes;
mod encoding;
mod errno;
mod esm;
mod globals;
mod loader;
mod process;
mod resolve;
mod sources;
#[cfg(test)]
mod tests;

pub(crate) use binding::tty::restore as restore_terminal;
pub(crate) use esm::Modules;
pub(crate) use globals::register;
pub(crate) use loader::resolve_path;
pub(crate) use process::emit_exit;
use sources::{find_script, script};

/// The builtin modules that scripts can load.
const PUBLIC_MODULES: &[&str] = &[
    "assert",
    "assert/strict",
    "async_hooks",
    "buffer",
    "child_process",
    "constants",
    "crypto",
    "diagnostics_channel",
    "events",
    "fs",
    "fs/promises",
    "module",
    "os",
    "path",
    "path/posix",
    "path/win32",
    "perf_hooks",
    "process",
    "punycode",
    "querystring",
    "readline",
    "readline/promises",
    "stream",
    "stream/promises",
    "string_decoder",
    "sys",
    "timers",
    "timers/promises",
    "tty",
    "url",
    "util",
    "util/types",
    "zlib",
];

/// The other builtin modules of Node.js. Their names never refer to a package.
const OTHER_MODULES: &[&str] = &[
    "_http_agent",
    "_http_client",
    "_http_common",
    "_http_incoming",
    "_http_outgoing",
    "_http_server",
    "_stream_duplex",
    "_stream_passthrough",
    "_stream_readable",
    "_stream_transform",
    "_stream_wrap",
    "_stream_writable",
    "_tls_common",
    "_tls_wrap",
    "cluster",
    "console",
    "dgram",
    "dns",
    "dns/promises",
    "domain",
    "http",
    "http2",
    "https",
    "inspector",
    "inspector/promises",
    "net",
    "repl",
    "stream/consumers",
    "stream/web",
    "tls",
    "trace_events",
    "v8",
    "vm",
    "wasi",
    "worker_threads",
    "node:sea",
    "node:sqlite",
    "node:test",
    "node:test/reporters",
];

/// Compile a source as the body of a function with these parameters. The
/// function starts on line 0, so lines and columns in errors match the file.
fn compile<'js>(ctx: &Ctx<'js>, source: &str, parameters: &str, filename: &str) -> Result<Function<'js>> {
    let code = format!("(function ({parameters}) {{\n{source}\n}})");
    let len = code.len();
    let (code, filename) = (code.into_bytes(), CString::new(filename)?);
    let mut terminated = code;
    terminated.push(0);
    let mut options = qjs::JSEvalOptions {
        version: qjs::JS_EVAL_OPTIONS_VERSION.cast_signed(),
        eval_flags: qjs::JS_EVAL_TYPE_GLOBAL.cast_signed(),
        filename: filename.as_ptr(),
        line_num: 0,
    };
    // SAFETY: QuickJS copies what it keeps from these buffers before it returns.
    let function = unsafe {
        let raw = qjs::JS_Eval2(ctx.as_raw().as_ptr(), terminated.as_ptr().cast(), len as _, &mut options);
        if qjs::JS_IsException(raw) {
            return Err(rquickjs::Error::Exception);
        }
        Value::from_raw(ctx.clone(), raw)
    };
    function.get()
}

fn library<'js>(ctx: Ctx<'js>, id: String) -> Result<Function<'js>> {
    sources::library(&ctx, &id)?
        .ok_or_else(|| Exception::throw_message(&ctx, &format!("mongo-sh does not include the Node.js file '{id}'")))
}

/// What the modules keep for the lifetime of the context.
struct NodeState<'js> {
    /// Where the shell started. Its global `require` resolves names from here.
    directory: String,
    process: Object<'js>,
    /// These stay the shell's own when a script replaces the globals.
    timer_functions: Object<'js>,
    queue_microtask: Function<'js>,
    realm: OnceCell<Object<'js>>,
    loader: OnceCell<Object<'js>>,
    es_modules: OnceCell<Object<'js>>,
    emit_exit: OnceCell<Function<'js>>,
}

js_state!(NodeState);

/// Get an object that belongs to the engine, creating it on first use.
fn once<'js>(
    ctx: &Ctx<'js>,
    field: for<'a> fn(&'a NodeState<'js>) -> &'a OnceCell<Object<'js>>,
    create: impl FnOnce(&Ctx<'js>) -> Result<Object<'js>>,
) -> Result<Object<'js>> {
    if let Some(object) = field(&state(ctx)).get() {
        return Ok(object.clone());
    }
    let object = create(ctx)?;
    Ok(field(&state(ctx)).get_or_init(|| object).clone())
}

/// The loader for builtin modules.
fn realm<'js>(ctx: &Ctx<'js>) -> Result<Object<'js>> {
    once(ctx, |node| &node.realm, create_realm)
}

fn create_realm<'js>(ctx: &Ctx<'js>) -> Result<Object<'js>> {
    let node = state::<NodeState>(ctx);
    let native = object!(ctx;
        "source" => Function::new(ctx.clone(), library)?,
        "hasSource" => Function::new(ctx.clone(), |id: String| sources::has_library(&id))?,
        "createBinding" => Function::new(ctx.clone(), binding::create)?,
        "script" => Function::new(ctx.clone(), |ctx: Ctx<'js>, name: String| find_script(&ctx, &name))?,
        "adoptBuffers" => Function::new(ctx.clone(), crate::bson_bindings::buffer::adopt)?,
        "callExpression" => Function::new(ctx.clone(), crate::diagnostics::call_expression)?,
        "moduleClass" => Function::new(ctx.clone(), loader::module_class)?,
        "publicModules" => PUBLIC_MODULES.to_vec(),
        "timerFunctions" => node.timer_functions.clone(),
        "queueMicrotask" => node.queue_microtask.clone(),
    );
    let process = node.process.clone();
    process::describe(ctx, &process)?;
    let realm: Object = script(ctx, "bootstrap")?.call((native, process.clone()))?;
    // Completing `process` already loads builtin modules.
    let realm = node.realm.get_or_init(|| realm).clone();
    process::complete(ctx, process, realm.clone())?;
    Ok(realm)
}

/// Load a builtin module by its id without the `node:` prefix.
pub(crate) fn builtin<'js, T: rquickjs::FromJs<'js>>(ctx: &Ctx<'js>, id: &str) -> Result<T> {
    realm(ctx)?.get::<_, Function>("requirePublic")?.call((id,))
}

/// Load one of Node's internal files.
fn internal<'js, T: rquickjs::FromJs<'js>>(ctx: &Ctx<'js>, id: &str) -> Result<T> {
    realm(ctx)?.get::<_, Function>("require")?.call((id,))
}
