//! `require()`: the native half of `js/loader.js` and `js/esm.js`.

use rquickjs::{function::This, Ctx, Function, Object, Result, Value};

use super::{compile, esm, once, realm, resolve, script, NodeState, OTHER_MODULES, PUBLIC_MODULES};
use crate::{
    js::{object, state},
    process,
    source::SourceFrame,
};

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
    once(ctx, |node| &node.es_modules, |ctx| script(ctx, "esm")?.call((natives(ctx)?, realm(ctx)?, loader(ctx)?)))
}

/// The class behind `require("module")`.
pub(super) fn module_class(ctx: Ctx<'_>) -> Result<Value<'_>> {
    loader(&ctx)?.get("Module")
}

/// The file that a path leads to, such as the main file of a package.
pub(crate) fn resolve_path(ctx: &Ctx<'_>, path: &str) -> Result<String> {
    let require: Object = shell_require(ctx)?.get()?;
    require.get::<_, Function>("resolve")?.call((path,))
}

/// The global `require`, which resolves names from where the shell started.
pub(super) fn shell_require<'js>(ctx: &Ctx<'js>) -> Result<Value<'js>> {
    let interactive = crate::settings::startup(ctx).interactive;
    let loader = loader(ctx)?;
    let require = loader.get::<_, Function>("shellRequire")?;
    require.call((This(loader), state::<NodeState>(ctx).directory.as_str(), interactive))
}
