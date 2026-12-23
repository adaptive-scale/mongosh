//! Logs the calls of shell methods that a script or the user makes.

use std::cell::Cell;

use rquickjs::{
    function::{IntoJsFunc, ParamRequirement, Params},
    object::Filter,
    CatchResultExt, Ctx, Object, Result, Value,
};
use serde_json::{json, Map, Value as Json};

use super::{is_open, methods::METHODS, write_event, Event};
use crate::{
    handles::{Collection, Database, Mongo},
    js::{json_string, properties::own_property},
    repl::{is_sensitive, redact},
};

/// MongoDB does not accept documents that are nested more deeply.
const MAX_DEPTH: usize = 100;

thread_local! {
    /// Whether a method that logs its calls is running.
    static IN_CALL: Cell<bool> = const { Cell::new(false) };
}

/// A method that logs its calls, if mongosh logs a method of that name.
pub(crate) struct Logged<F> {
    name: Option<&'static str>,
    function: F,
}

impl<F> Logged<F> {
    pub(crate) fn new(name: &str, function: F) -> Self {
        let mut names = METHODS.iter().flat_map(|(_, methods)| methods.iter().map(|(name, _)| *name));
        Self { name: names.find(|logged| *logged == name), function }
    }
}

impl<'js, P, F: IntoJsFunc<'js, P>> IntoJsFunc<'js, P> for Logged<F> {
    fn param_requirements() -> ParamRequirement {
        F::param_requirements()
    }

    fn call(&self, params: Params<'_, 'js>) -> Result<Value<'js>> {
        // The shell calls its own methods too: in other methods, and without any script.
        let made_by_script = || is_open() && !IN_CALL.get() && params.ctx().script_or_module_name(0).is_some();
        let Some(name) = self.name.filter(|_| made_by_script()) else { return self.function.call(params) };
        let arguments = (0..params.len()).filter_map(|index| params.arg(index)).collect();
        // A value that cannot be described must not stop the call.
        let _ = log(params.ctx(), name, params.this(), arguments).catch(params.ctx());
        IN_CALL.set(true);
        let result = self.function.call(params);
        IN_CALL.set(false);
        result
    }
}

fn log<'js>(ctx: &Ctx<'js>, method: &str, receiver: Value<'js>, arguments: Vec<Value<'js>>) -> Result<()> {
    let class: Option<String> = crate::help::shell_type(&receiver)?.get()?;
    let class = class.unwrap_or_default();
    let methods = METHODS.iter().find(|(logged, _)| *logged == class).map(|(_, methods)| *methods);
    let Some((_, names)) = methods.and_then(|methods| methods.iter().find(|(logged, _)| *logged == method)) else {
        return Ok(());
    };
    let named = Object::new(ctx.clone())?;
    for (name, value) in names.split_whitespace().zip(arguments).filter(|(name, _)| *name != "_") {
        named.set(name, value)?;
    }
    let text = describe(ctx, named)?;
    if is_sensitive(&text) {
        return Ok(());
    }

    let mut attributes = Map::from_iter([("method".to_owned(), json!(method)), ("class".to_owned(), json!(class))]);
    attributes.extend(target(&class, receiver)?);
    attributes.insert("arguments".to_owned(), serde_json::from_str(&text).unwrap_or_default());
    write_event(Event::ApiCall, Some(redacted(Json::Object(attributes)).to_string()));
    Ok(())
}

/// The arguments as JSON, or how the shell shows them if that is not possible.
fn describe<'js>(ctx: &Ctx<'js>, arguments: Object<'js>) -> Result<String> {
    if is_plain(arguments.as_value(), 0)? {
        if let Ok(text) = json_string(ctx, arguments.clone()).catch(ctx) {
            return Ok(text);
        }
    }
    let shown: String = crate::inspect::function(ctx).call((arguments,))?;
    Ok(json!({ "_inspected": shown }).to_string())
}

/// The database, collection or address that a method belongs to.
fn target<'js>(class: &str, receiver: Value<'js>) -> Result<Vec<(String, Json)>> {
    let collection = match class {
        "Collection" => Collection::find(receiver.clone()),
        "Bulk" | "Explainable" => {
            receiver.as_object().map(|object| object.get("_collection")).transpose()?.and_then(Collection::find)
        }
        _ => None,
    };
    let database = collection.as_ref().map(Collection::database).or_else(|| Database::find(receiver.clone()));
    let attributes = [
        ("db", database.map(|database| database.name())),
        ("coll", collection.map(|collection| collection.name())),
        ("uri", Mongo::find(receiver).map(|mongo| mongo.redacted_uri())),
    ];
    Ok(attributes.into_iter().filter_map(|(name, value)| Some((name.to_owned(), json!(value?)))).collect())
}

/// Whether a value can be written as JSON without running code of the script, such
/// as a getter, and without going around in circles.
fn is_plain(value: &Value<'_>, depth: usize) -> Result<bool> {
    let Some(object) = value.as_object() else { return Ok(true) };
    if value.is_proxy() || depth > MAX_DEPTH {
        return Ok(false);
    }
    for key in object.own_keys::<Value>(Filter::new().string().enum_only()) {
        let Some(property) = own_property(object, &key?)? else { continue };
        if property.getter.is_some() || !is_plain(&property.value, depth + 1)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Replace private values in every text.
fn redacted(value: Json) -> Json {
    match value {
        Json::String(text) => Json::String(redact(&text).into_owned()),
        Json::Array(items) => items.into_iter().map(redacted).collect(),
        Json::Object(fields) => fields.into_iter().map(|(name, value)| (name, redacted(value))).collect(),
        value => value,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{classes::ShellClass, engine::Engine};

    #[test]
    fn every_logged_method_exists() {
        Engine::new().unwrap().context().with(|ctx| {
            for (class, methods) in METHODS {
                let prototype = ShellClass::from_name(class).unwrap().prototype(&ctx).unwrap();
                for (method, _) in *methods {
                    assert!(prototype.get::<_, Value>(*method).unwrap().is_function(), "{class}.{method}");
                }
            }
        });
    }

    #[test]
    fn private_values_are_redacted_at_every_depth() {
        let value = json!({ "a": [{ "mail": "jane@example.com" }], "n": 1 });
        assert_eq!(redacted(value), json!({ "a": [{ "mail": "<email>" }], "n": 1 }));
    }
}
