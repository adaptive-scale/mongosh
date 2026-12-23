//! ES modules. `js/modules.js` decides what a name refers to and what to
//! compile. This module connects those answers to the engine's loader.

use rquickjs::{
    loader::{ImportAttributes, Loader, Resolver},
    module::Declared,
    promise::PromiseState,
    CatchResultExt, CaughtError, Ctx, Function, IntoJs, Module, Object, Result, Value,
};

use super::{modules, resolve};
use crate::source::SourceFrame;

pub(crate) struct Modules;

fn type_of(attributes: Option<ImportAttributes<'_>>) -> Result<Option<String>> {
    attributes.map_or(Ok(None), |attributes| attributes.get_type())
}

impl Resolver for Modules {
    fn resolve<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        base: &str,
        name: &str,
        _: Option<ImportAttributes<'js>>,
    ) -> Result<String> {
        resolve::clear_cache();
        modules::es_modules(ctx)?.get::<_, Function>("resolve")?.call((name, base))
    }
}

impl Loader for Modules {
    fn load<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        name: &str,
        attributes: Option<ImportAttributes<'js>>,
    ) -> Result<Module<'js, Declared>> {
        let loaded: Object =
            modules::es_modules(ctx)?.get::<_, Function>("load")?.call((name, type_of(attributes)?))?;
        let source: String = loaded.get("source")?;
        SourceFrame::remember(ctx, name, &source)?;
        let module = Module::declare(ctx.clone(), name, source)?;
        let meta = module.meta()?;
        for property in loaded.get::<_, Object>("meta")?.props::<String, Value>() {
            let (key, value) = property?;
            meta.set(key, value)?;
        }
        Ok(module)
    }
}

pub(super) fn declare(ctx: Ctx<'_>, name: String, source: String) -> Result<()> {
    Module::declare(ctx, name, source).map(|_| ())
}

/// Evaluate a module that exports `namespace`. Returns the state of its
/// evaluation, the promise for it, and the namespace or the thrown value.
pub(super) fn evaluate<'js>(ctx: Ctx<'js>, name: String, source: String) -> Result<Vec<Value<'js>>> {
    let (module, promise) = Module::declare(ctx.clone(), name, source)?.eval()?;
    let (state, value) = match promise.state() {
        PromiseState::Pending => ("pending", Value::new_undefined(ctx.clone())),
        PromiseState::Resolved => ("fulfilled", module.get("namespace")?),
        PromiseState::Rejected => {
            let reason = match promise.result::<Value>().unwrap_or(Err(rquickjs::Error::Exception)).catch(&ctx) {
                Ok(value) | Err(CaughtError::Value(value)) => value,
                Err(CaughtError::Exception(exception)) => exception.into_value(),
                Err(CaughtError::Error(error)) => return Err(error),
            };
            ("rejected", reason)
        }
    };
    Ok(vec![state.into_js(&ctx)?, promise.into_value(), value])
}
