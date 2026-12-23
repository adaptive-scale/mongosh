//! `require()` and the globals that Node.js adds, all created on first use.

use std::cell::OnceCell;

use rquickjs::{
    function::This,
    object::{Accessor, Property},
    Ctx, Function, Object, Result, Value,
};

use super::{builtin, compile, esm, internal, once, realm, resolve, script, NodeState, OTHER_MODULES, PUBLIC_MODULES};
use crate::{
    js::{install, object, state},
    process,
    source::SourceFrame,
};

/// Globals that come from a builtin module under the same name.
const MODULE_GLOBALS: &[(&str, &str)] = &[
    ("Buffer", "buffer"),
    ("atob", "buffer"),
    ("btoa", "buffer"),
    ("URL", "url"),
    ("URLSearchParams", "url"),
    ("TextDecoder", "util"),
    ("TextEncoder", "util"),
];

fn read_source(ctx: Ctx<'_>, filename: String) -> Result<String> {
    let source = process::read_text_file(&ctx, &filename)?;
    Ok(source.strip_prefix('\u{feff}').map(str::to_owned).unwrap_or(source))
}

fn compile_module<'js>(ctx: Ctx<'js>, source: String, filename: String) -> Result<Function<'js>> {
    SourceFrame::remember(&ctx, &filename, &source)?;
    // A script may start with an interpreter line.
    let source = if source.starts_with("#!") { format!("//{source}") } else { source };
    compile(&ctx, &source, "exports, require, module, __filename, __dirname", &filename)
}

fn is_module_syntax(source: String) -> bool {
    let allocator = oxc_allocator::Allocator::default();
    let kind = oxc_span::SourceType::unambiguous();
    let parsed = oxc_parser::Parser::new(&allocator, &source, kind).parse();
    parsed.errors.is_empty() && parsed.module_record.has_module_syntax
}

fn global_paths() -> Vec<String> {
    let node_path = std::env::var_os("NODE_PATH").unwrap_or_default();
    let mut paths: Vec<_> = std::env::split_paths(&node_path).filter(|path| !path.as_os_str().is_empty()).collect();
    if let Some(home) = std::env::home_dir() {
        paths.extend([home.join(".node_modules"), home.join(".node_libraries")]);
    }
    paths.into_iter().map(|path| path.to_string_lossy().into_owned()).collect()
}

/// Every builtin module, in the order of Node's `module.builtinModules`.
fn builtin_modules() -> Vec<&'static str> {
    let mut names = [PUBLIC_MODULES, OTHER_MODULES].concat();
    names.sort_unstable_by_key(|name| (name.starts_with("node:"), *name));
    names
}

/// The functions that the scripts of both loaders use.
fn natives<'js>(ctx: &Ctx<'js>) -> Result<Object<'js>> {
    Ok(object!(ctx;
        "builtinModules" => builtin_modules(),
        "directory" => state::<NodeState>(ctx).directory.as_str(),
        "globalPaths" => Function::new(ctx.clone(), global_paths)?,
        "clearCache" => Function::new(ctx.clone(), resolve::clear_cache)?,
        "resolve" => Function::new(ctx.clone(), |ctx: Ctx<'js>, require: bool, request: String, directory: String| {
            let kind = if require { resolve::Kind::Require } else { resolve::Kind::Import };
            resolve::resolve(ctx, kind, &request, &directory)
        })?,
        "format" => Function::new(ctx.clone(), |filename: String| resolve::format(&filename))?,
        "readSource" => Function::new(ctx.clone(), read_source)?,
        "compile" => Function::new(ctx.clone(), compile_module)?,
        "isModuleSyntax" => Function::new(ctx.clone(), is_module_syntax)?,
        "requireModule" => Function::new(ctx.clone(), |ctx: Ctx<'js>, filename: String| -> Result<Value<'js>> {
            es_modules(&ctx)?.get::<_, Function>("requireModule")?.call((filename,))
        })?,
        "turn" => Function::new(ctx.clone(), crate::scheduler::turn)?,
        "declare" => Function::new(ctx.clone(), esm::declare)?,
        "evaluate" => Function::new(ctx.clone(), esm::evaluate)?,
    ))
}

/// The CommonJS loader.
fn loader<'js>(ctx: &Ctx<'js>) -> Result<Object<'js>> {
    once(
        ctx,
        |node| &node.loader,
        |ctx| {
            // The realm completes `process`, so it comes first.
            let realm = realm(ctx)?;
            script(ctx, "loader")?.call((natives(ctx)?, realm, state::<NodeState>(ctx).process.clone()))
        },
    )
}

/// The rules for ES modules.
pub(super) fn es_modules<'js>(ctx: &Ctx<'js>) -> Result<Object<'js>> {
    once(ctx, |node| &node.es_modules, |ctx| script(ctx, "modules")?.call((natives(ctx)?, realm(ctx)?, loader(ctx)?)))
}

/// Define a global that is computed on first use and can be replaced.
fn lazy<'js>(
    ctx: &Ctx<'js>,
    name: &'static str,
    enumerable: bool,
    create: impl Fn(&Ctx<'js>) -> Result<Value<'js>> + 'js,
) -> Result<()> {
    let define = move |ctx: &Ctx<'js>, value: Value<'js>| {
        let property = Property::from(value).writable().configurable();
        ctx.globals().prop(name, if enumerable { property.enumerable() } else { property })
    };
    let get = move |ctx: Ctx<'js>| {
        let value = create(&ctx)?;
        define(&ctx, value.clone())?;
        Ok::<_, rquickjs::Error>(value)
    };
    let accessor = Accessor::from(get).set(move |ctx: Ctx<'js>, value: Value<'js>| define(&ctx, value)).configurable();
    ctx.globals().prop(name, if enumerable { accessor.enumerable() } else { accessor })
}

/// `process.getBuiltinModule()`: a module by name, or undefined.
pub(super) fn public_builtin(ctx: Ctx<'_>, id: String) -> Result<Value<'_>> {
    let name = id.strip_prefix("node:").unwrap_or(&id);
    if PUBLIC_MODULES.contains(&name) || matches!(name, "module" | "process") {
        return loader(&ctx)?.get::<_, Function>("loadBuiltin")?.call((name,));
    }
    Ok(Value::new_undefined(ctx))
}

pub(crate) fn register(ctx: &Ctx<'_>) -> Result<()> {
    super::process::start_clock();
    let global = ctx.globals();
    let timer_functions = Object::new(ctx.clone())?;
    for name in ["setTimeout", "setInterval", "setImmediate", "clearTimeout", "clearInterval", "clearImmediate"] {
        timer_functions.set(name, global.get::<_, Function>(name)?)?;
    }
    install(
        ctx,
        NodeState {
            directory: process::cwd(),
            process: global.get("process")?,
            timer_functions,
            queue_microtask: global.get("queueMicrotask")?,
            realm: OnceCell::new(),
            loader: OnceCell::new(),
            es_modules: OnceCell::new(),
            emit_exit: OnceCell::new(),
        },
    )?;
    lazy(ctx, "process", false, |ctx| {
        realm(ctx)?;
        Ok(state::<NodeState>(ctx).process.clone().into_value())
    })?;
    lazy(ctx, "require", true, |ctx| {
        let interactive = crate::settings::startup(ctx).interactive;
        let loader = loader(ctx)?;
        loader.get::<_, Function>("shellRequire")?.call((
            This(loader),
            state::<NodeState>(ctx).directory.as_str(),
            interactive,
        ))
    })?;
    for &(name, module) in MODULE_GLOBALS {
        lazy(ctx, name, true, move |ctx| builtin::<Object>(ctx, module)?.get(name))?;
    }
    for &name in PUBLIC_MODULES.iter().filter(|name| !name.contains('/')) {
        lazy(ctx, name, name == "crypto", move |ctx| builtin(ctx, name))?;
    }
    for name in ["Event", "EventTarget"] {
        lazy(ctx, name, false, move |ctx| internal::<Object>(ctx, "internal/event_target")?.get(name))?;
    }
    for name in ["DOMException", "structuredClone"] {
        lazy(ctx, name, false, move |ctx| {
            realm(ctx)?.get::<_, Function>("internalBinding")?.call::<_, Object>(("messaging",))?.get(name)
        })?;
    }
    global.prop("global", Property::from(global.clone()).writable().configurable())?;
    lazy(ctx, "module", false, |ctx| loader(ctx)?.get("Module"))
}
