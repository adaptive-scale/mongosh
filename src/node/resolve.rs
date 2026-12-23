//! Module resolution with `oxc_resolver`.

use std::{cell::OnceCell, path::Path};

use oxc_resolver::{ModuleType, ResolveError, ResolveOptions, Resolver};
use rquickjs::{Ctx, IntoJs, Object, Result, Value};

use crate::js::object;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Require,
    Import,
}

struct Resolvers {
    require: Resolver,
    import: Resolver,
}

thread_local! {
    static RESOLVERS: OnceCell<Resolvers> = const { OnceCell::new() };
}

fn with_resolver<T>(kind: Kind, read: impl FnOnce(&Resolver) -> T) -> T {
    RESOLVERS.with(|resolvers| {
        let resolvers = resolvers.get_or_init(|| {
            let strings = |values: &[&str]| values.iter().map(|&value| value.to_owned()).collect::<Vec<_>>();
            let common = ResolveOptions {
                main_fields: strings(&["main"]),
                module_type: true,
                symlinks: true,
                ..ResolveOptions::default()
            };
            let require = Resolver::new(ResolveOptions {
                condition_names: strings(&["node", "require", "module-sync", "node-addons"]),
                extensions: strings(&[".js", ".json", ".node"]),
                node_path: true,
                ..common.clone()
            });
            // `import` never guesses extensions or looks in NODE_PATH.
            let import = require.clone_with_options(ResolveOptions {
                condition_names: strings(&["node", "import", "module-sync", "node-addons"]),
                extensions: Vec::new(),
                fully_specified: true,
                node_path: false,
                ..common
            });
            Resolvers { require, import }
        });
        read(match kind {
            Kind::Require => &resolvers.require,
            Kind::Import => &resolvers.import,
        })
    })
}

/// Forget what was read from disk, because a script may have changed it.
pub(super) fn clear_cache() {
    // Both resolvers share one cache.
    with_resolver(Kind::Require, |resolver| resolver.clear_cache());
}

/// The path of a module, or an object that describes why there is none.
pub(super) fn resolve<'js>(ctx: Ctx<'js>, kind: Kind, request: &str, directory: &str) -> Result<Value<'js>> {
    let error = match with_resolver(kind, |resolver| resolver.resolve(directory, request)) {
        Ok(resolution) => return resolution.full_path().to_string_lossy().into_js(&ctx),
        Err(error) => error,
    };
    let directory_of = |path: &Path| path.parent().unwrap_or(path).to_string_lossy().into_owned();
    let described: Object = match error {
        ResolveError::PackagePathNotExported { subpath, package_json_path, .. } => object!(ctx;
            "code" => "ERR_PACKAGE_PATH_NOT_EXPORTED",
            "subpath" => subpath,
            "directory" => directory_of(&package_json_path),
        ),
        ResolveError::PackageImportNotDefined(specifier, path) => object!(ctx;
            "code" => "ERR_PACKAGE_IMPORT_NOT_DEFINED",
            "subpath" => specifier,
            "directory" => directory_of(&path),
        ),
        ResolveError::InvalidPackageTarget(target, subpath, path) => object!(ctx;
            "code" => "ERR_INVALID_PACKAGE_TARGET",
            "subpath" => subpath,
            "directory" => directory_of(&path),
            "target" => target,
        ),
        ResolveError::Json(error) => object!(ctx;
            "code" => "ERR_INVALID_PACKAGE_CONFIG",
            "path" => error.path.to_string_lossy().into_owned(),
            "message" => error.message,
        ),
        _ => object!(ctx; "code" => "MODULE_NOT_FOUND"),
    };
    described.into_js(&ctx)
}

/// The format that the extension or the nearest package.json gives a file.
pub(super) fn format(filename: &str) -> Option<&'static str> {
    let directory = Path::new(filename).parent()?;
    let resolution = with_resolver(Kind::Require, |resolver| resolver.resolve(directory, filename)).ok()?;
    Some(match resolution.module_type()? {
        ModuleType::Module => "module",
        ModuleType::CommonJs => "commonjs",
        ModuleType::Json => "json",
        ModuleType::Wasm => "wasm",
        ModuleType::Addon => "addon",
    })
}
