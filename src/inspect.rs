//! Shell value formatting with the layout and custom hooks used by mongosh.

use std::collections::HashSet;

use rquickjs::{
    function::{Opt, This},
    object::Property,
    Array, Atom, Coerced, Constructor, Ctx, Error, Exception, Function, IntoJs, Object, Result, Symbol, Value,
};

use crate::{engine::msh, js::call, shell_core::with_code_units};

mod layout;
mod structure;
mod text;

const OPTION_NAMES: &[&str] = &[
    "showHidden",
    "depth",
    "colors",
    "customInspect",
    "maxArrayLength",
    "maxStringLength",
    "breakLength",
    "compact",
    "sorted",
    "getters",
];

#[derive(Clone, Copy, PartialEq)]
enum Compact {
    True,
    Levels(f64),
    False,
}

pub(crate) const UNLIMITED_OPTIONS: [&str; 3] = ["depth", "maxArrayLength", "maxStringLength"];

#[derive(Clone, Copy)]
struct Limits {
    depth: Option<f64>,
    array_length: f64,
    string_length: f64,
}

impl Limits {
    const UNLIMITED: Self =
        Self { depth: Some(f64::INFINITY), array_length: f64::INFINITY, string_length: f64::INFINITY };
}

struct Settings<'js> {
    options: Object<'js>,
    custom_stylize: Option<Function<'js>>,
    colors: bool,
    show_hidden: bool,
    custom_inspect: bool,
    limits: Limits,
    break_length: f64,
    compact: Compact,
    sorted: Value<'js>,
    getters: bool,
    node_dates: bool,
}

impl<'js> Settings<'js> {
    fn new(ctx: &Ctx<'js>, opts: Option<Object<'js>>) -> Result<Self> {
        let options = Object::new(ctx.clone())?;
        let defaults: Object = msh(ctx).get("inspectDefaults")?;
        for entry in defaults.props::<String, Value>() {
            let (key, value) = entry?;
            options.set(key, value)?;
        }
        let mut custom_stylize = None;
        let mut node_dates = false;
        if let Some(opts) = opts {
            node_dates = flag(&opts, "nodeDates")?;
            for key in opts.keys::<String>() {
                let key = key?;
                if defaults.contains_key(key.as_str())? {
                    let value: Value = opts.get(key.as_str())?;
                    if !value.is_undefined() {
                        options.set(key, value)?;
                    }
                }
            }
            if opts.get::<_, Value>("colors")?.is_undefined() {
                custom_stylize = opts.get::<_, Value>("stylize")?.into_function();
            }
        }
        let colors = flag(&options, "colors")?;
        if colors {
            custom_stylize = None;
        }
        let show_hidden = flag(&options, "showHidden")?;
        let custom_inspect = flag(&options, "customInspect")?;
        let getters = flag(&options, "getters")?;
        let depth: Value = options.get("depth")?;
        let depth = if depth.is_null() { None } else { Some(number(depth)?) };
        let max_array_length = array_limit(&options, "maxArrayLength")?;
        let max_string_length = array_limit(&options, "maxStringLength")?;
        let compact: Value = options.get("compact")?;
        let compact = if compact.as_bool() == Some(true) {
            Compact::True
        } else if let Some(levels) = compact.as_number() {
            Compact::Levels(levels)
        } else {
            Compact::False
        };
        let break_length = number(options.get("breakLength")?)?;
        let sorted = options.get("sorted")?;
        Ok(Self {
            options,
            custom_stylize,
            colors,
            show_hidden,
            custom_inspect,
            limits: Limits { depth, array_length: max_array_length, string_length: max_string_length },
            break_length,
            compact,
            sorted,
            getters,
            node_dates,
        })
    }
}

struct Inspector<'js> {
    ctx: Ctx<'js>,
    settings: Settings<'js>,
    full_depth: bool,
    indentation: usize,
    current_depth: usize,
    seen: Vec<Object<'js>>,
    circular: Vec<Object<'js>>,
}

impl<'js> Inspector<'js> {
    fn new(ctx: Ctx<'js>, settings: Settings<'js>) -> Self {
        Self {
            ctx,
            settings,
            full_depth: false,
            indentation: 0,
            current_depth: 0,
            seen: Vec::new(),
            circular: Vec::new(),
        }
    }

    fn server_document(&mut self, object: &Object<'js>) -> Result<String> {
        let previous = std::mem::replace(&mut self.full_depth, true);
        let indentation = std::mem::take(&mut self.indentation);
        let current_depth = std::mem::take(&mut self.current_depth);
        let result = self.raw(object, 0);
        self.full_depth = previous;
        self.indentation = indentation;
        self.current_depth = current_depth;
        result.map(|text| text::line_indent(&text, indentation))
    }

    fn stylize(&self, value: &str, style: &str) -> Result<String> {
        if let Some(stylize) = &self.settings.custom_stylize {
            js_text(stylize.call((value, style))?)
        } else if self.settings.colors {
            Ok(text::paint(value, style))
        } else {
            Ok(value.to_owned())
        }
    }

    fn styler(&self) -> Result<Function<'js>> {
        if let Some(stylize) = self.settings.custom_stylize.clone() {
            return Ok(stylize);
        }
        let internals = msh(&self.ctx);
        internals.get(if self.settings.colors { "inspectWithColor" } else { "inspectWithoutColor" })
    }

    fn user_options(&self) -> Result<Object<'js>> {
        let options = Object::new(self.ctx.clone())?;
        options.set("stylize", self.styler()?)?;
        for key in OPTION_NAMES {
            if self.full_depth && UNLIMITED_OPTIONS.contains(key) {
                options.set(*key, f64::INFINITY)?;
            } else {
                options.set(*key, self.settings.options.get::<_, Value>(*key)?)?;
            }
        }
        Ok(options)
    }

    fn limits(&self) -> Limits {
        if self.full_depth {
            Limits::UNLIMITED
        } else {
            self.settings.limits
        }
    }

    fn over_depth(&self, depth: usize) -> bool {
        self.limits().depth.is_some_and(|max| depth as f64 > max)
    }

    fn value(&mut self, value: Value<'js>, depth: usize) -> Result<String> {
        crate::js::stack::StackBudget::check(&self.ctx)?;
        self.format_value(value, depth)
    }

    fn format_value(&mut self, mut value: Value<'js>, depth: usize) -> Result<String> {
        while value.is_proxy() {
            // QuickJS duplicates the target for the caller without invoking the handler.
            value = unsafe {
                let raw = rquickjs::qjs::JS_GetProxyTarget(self.ctx.as_raw().as_ptr(), value.as_raw());
                Value::from_raw(self.ctx.clone(), raw)
            };
            if value.is_exception() {
                self.ctx.catch();
                return self.stylize("<Revoked Proxy>", "special");
            }
        }
        if value.is_null() {
            return self.stylize("null", "null");
        }
        let Some(object) = value.as_object() else {
            return self.primitive(value.clone(), true);
        };
        let internals = msh(&self.ctx);
        if self.settings.custom_inspect {
            let symbol = crate::js::ShellSymbol::Inspect.get(&self.ctx)?;
            let custom = quiet(&self.ctx, object.get::<_, Value>(symbol))?.and_then(Value::into_function);
            if let Some(custom) = custom {
                let constructor: Value = object.get("constructor")?;
                let is_prototype = constructor
                    .as_object()
                    .map(|constructor| Ok::<_, Error>(constructor.get::<_, Value>("prototype")? == value))
                    .transpose()?
                    .unwrap_or(false);
                if !is_prototype {
                    let remaining = match self.limits().depth {
                        Some(max) => (max - depth as f64).into_js(&self.ctx)?,
                        None => Value::new_null(self.ctx.clone()),
                    };
                    let result: Value = custom.call((
                        This(object.clone()),
                        remaining,
                        self.user_options()?,
                        internals.get::<_, Function>("inspect")?,
                    ))?;
                    if result != value {
                        let formatted = if result.is_null() || (result.is_object() && !result.is_function()) {
                            self.value(result, depth)?
                        } else {
                            js_text(result)?
                        };
                        return Ok(text::line_indent(&formatted, self.indentation));
                    }
                }
            }
        }

        let seen = self.seen.contains(object);
        let server_values: Object = internals.get("serverValues")?;
        if call::<bool>(&server_values, "has", (value.clone(),))? && !seen {
            return self.server_document(object);
        }
        if seen {
            let index = match self.circular.iter().position(|candidate| candidate == object) {
                Some(index) => index + 1,
                None => {
                    self.circular.push(object.clone());
                    self.circular.len()
                }
            };
            return self.stylize(&format!("[Circular *{index}]"), "special");
        }
        self.raw(object, depth)
    }

    fn primitive(&self, value: Value<'js>, styled: bool) -> Result<String> {
        let style = |value: &str, kind: &str| {
            if styled {
                self.stylize(value, kind)
            } else {
                Ok(value.to_owned())
            }
        };
        if let Some(string) = value.as_string() {
            return with_code_units(string, |mut units| {
                let mut trailer = String::new();
                let limit = self.limits().string_length;
                if units.len() as f64 > limit {
                    trailer = text::remaining(units.len() as f64 - limit, "character");
                    let end = if limit < 0.0 { (units.len() as f64 + limit.trunc()).max(0.0) } else { limit };
                    units = &units[..units.len().min(end as usize)];
                }
                let formatted = if self.settings.compact != Compact::True
                    && units.len() > 16
                    && units.len() as f64 > self.settings.break_length - self.indentation as f64 - 4.0
                {
                    let lines = units.split_inclusive(|unit| *unit == u16::from(b'\n'));
                    let lines =
                        lines.map(|line| style(&text::quote_units(line), "string")).collect::<Result<Vec<_>>>()?;
                    lines.join(&format!(" +\n{}", " ".repeat(self.indentation + 2)))
                } else {
                    style(&text::quote_units(units), "string")?
                };
                Ok(formatted + &trailer)
            })?;
        }
        if let Some((text, kind)) = scalar_text(&value)? {
            return style(&text, kind);
        }
        if value.is_big_int() {
            return style(&format!("{}n", js_text(value)?), "bigint");
        }
        if value.is_undefined() {
            return style("undefined", "undefined");
        }
        if value.is_symbol() {
            let string: Function = self.ctx.globals().get("String")?;
            return style(&string.call::<_, String>((value,))?, "symbol");
        }
        if value.is_null() {
            return Err(Exception::throw_type(&self.ctx, "cannot read property 'toString' of null"));
        }
        let object = Object::from_value(value)?;
        style(&call::<String>(&object, "toString", ())?, "symbol")
    }
}

fn scalar_text(value: &Value<'_>) -> Result<Option<(String, &'static str)>> {
    if let Some(number) = value.as_number() {
        let text = if number == 0.0 && number.is_sign_negative() { "-0".into() } else { js_text(value.clone())? };
        Ok(Some((text, "number")))
    } else if let Some(boolean) = value.as_bool() {
        Ok(Some((boolean.to_string(), "boolean")))
    } else {
        Ok(None)
    }
}

/// Format a scalar shell result using the same styles as the full inspector.
pub(crate) fn format_scalar(value: &Value<'_>, colors: bool) -> Result<Option<String>> {
    let scalar = if value.is_null() { Some(("null".into(), "null")) } else { scalar_text(value)? };
    Ok(scalar.map(|(value, style)| if colors { text::paint(&value, style) } else { value }))
}

fn flag(object: &Object<'_>, key: &str) -> Result<bool> {
    Ok(object.get::<_, Coerced<bool>>(key)?.0)
}

fn number(value: Value<'_>) -> Result<f64> {
    Ok(value.get::<Coerced<f64>>()?.0)
}

fn array_limit(options: &Object<'_>, key: &str) -> Result<f64> {
    let value: Value = options.get(key)?;
    if value.is_null() {
        options.set(key, f64::INFINITY)?;
        Ok(f64::INFINITY)
    } else {
        number(value)
    }
}

fn js_text(value: Value<'_>) -> Result<String> {
    Ok(value.get::<Coerced<String>>()?.0)
}

fn quiet<T>(ctx: &Ctx<'_>, value: Result<T>) -> Result<Option<T>> {
    match value {
        Ok(value) => Ok(Some(value)),
        Err(Error::Exception) => {
            ctx.catch();
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

fn inspect<'js>(ctx: Ctx<'js>, value: Opt<Value<'js>>, options: Opt<Value<'js>>) -> Result<String> {
    let value = value.0.unwrap_or_else(|| Value::new_undefined(ctx.clone()));
    let options = options.0.filter(|value| !value.is_function()).and_then(Value::into_object);
    let marker = 0;
    let _budget = crate::js::stack::StackBudget::enter(&marker);
    let settings = Settings::new(&ctx, options)?;
    Inspector::new(ctx, settings).value(value, 0)
}

fn default_options<'js>(ctx: &Ctx<'js>) -> Result<Object<'js>> {
    let defaults = Object::new(ctx.clone())?;
    defaults.set("showHidden", false)?;
    defaults.set("depth", 2)?;
    defaults.set("colors", false)?;
    defaults.set("customInspect", true)?;
    defaults.set("maxArrayLength", 100)?;
    defaults.set("maxStringLength", 10000)?;
    defaults.set("breakLength", 80)?;
    defaults.set("compact", 3)?;
    defaults.set("sorted", false)?;
    defaults.set("getters", false)?;
    Ok(defaults)
}

/// Keep the server-document formatting policy in the inspector. Use a
/// worklist so marking deeply nested replies does not recurse on the stack.
pub(crate) fn mark_server<'js>(value: Value<'js>, recursive: bool) -> Result<Value<'js>> {
    let ctx = value.ctx();
    let internals = msh(ctx);
    if !flag(&internals.get("config")?, "deepInspect")? {
        return Ok(value);
    }
    let marked: Object = internals.get("serverValues")?;
    let add: Function = marked.get("add")?;
    if !recursive {
        add.call::<_, ()>((This(marked), value.clone()))?;
        return Ok(value);
    }
    let intrinsics: Object = internals.get("inspectIntrinsics")?;
    let plain: Object = intrinsics.get("objectPrototype")?;
    let get_prototype_of: Function = intrinsics.get("objectGetPrototypeOf")?;
    let mut pending = vec![value.clone()];
    let mut seen = HashSet::new();
    while let Some(node) = pending.pop() {
        let Some(node_object) = node.as_object().filter(|_| !node.is_function()) else { continue };
        if !seen.insert(node_object.clone()) {
            continue;
        }
        if let Some(array) = node.as_array() {
            add.call::<_, ()>((This(marked.clone()), node.clone()))?;
            for element in array.iter::<Value>() {
                pending.push(element?);
            }
        } else if get_prototype_of.call::<_, Option<Object>>((node_object.clone(),))?.as_ref() == Some(&plain) {
            add.call::<_, ()>((This(marked.clone()), node.clone()))?;
            for property in node_object.props::<Atom, Value>() {
                pending.push(property?.1);
            }
        }
    }
    Ok(value)
}

pub fn register<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let internals = msh(ctx);
    structure::capture_intrinsics(ctx, &internals)?;
    let weak_set: Constructor = ctx.globals().get("WeakSet")?;
    let server_values: Object = weak_set.construct(())?;
    // Reply decoration must still work when a script changes WeakSet.prototype.
    for method in ["add", "has"] {
        server_values.prop(method, Property::from(server_values.get::<_, Function>(method)?))?;
    }
    internals.prop("serverValues", Property::from(server_values))?;

    let defaults = default_options(ctx)?;
    internals.prop("inspectDefaults", Property::from(defaults.clone()))?;
    internals.prop(
        "inspectWithColor",
        Property::from(
            Function::new(ctx.clone(), |value: String, style: String| text::paint(&value, &style))?
                .with_name("stylizeWithColor")?,
        ),
    )?;
    internals.prop(
        "inspectWithoutColor",
        Property::from(Function::new(ctx.clone(), |value: Value<'js>| value)?.with_name("stylizeNoColor")?),
    )?;
    let inspect = Function::new(ctx.clone(), inspect)?.with_name("inspect")?.with_length(2)?;
    inspect.set("custom", crate::js::ShellSymbol::Inspect.get(ctx)?)?;
    inspect.set("defaultOptions", defaults)?;
    internals.set("inspect", inspect)?;
    internals.set("strEscape", Function::new(ctx.clone(), text::quote)?.with_name("strEscape")?)?;
    internals.set(
        "removeColors",
        Function::new(ctx.clone(), |value: Value<'js>| {
            let coercion: Function = value.ctx().globals().get("String")?;
            Ok::<_, Error>(text::remove_colors(&coercion.call::<_, String>((value,))?).into_owned())
        })?,
    )?;
    internals.set(
        "stylize",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, value: Value<'js>, style: Value<'js>| {
            let config: Object = msh(&ctx).get("config")?;
            if flag(&config, "colors")? {
                text::paint(&js_text(value)?, &js_text(style)?).into_js(&ctx)
            } else {
                Ok(value)
            }
        })?,
    )
}

#[cfg(test)]
mod tests {
    use super::mark_server;
    use crate::engine::{eval_user, Engine};

    #[test]
    fn plain_objects_do_not_call_boxed_primitive_methods() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            let result = eval_user(
                &ctx,
                "let calls = 0; Number.prototype.valueOf = () => { ++calls; return 1; }; const text = __msh.inspect({n: 2}); text + ':' + calls;",
                "<test>",
            )
            .unwrap();
            assert_eq!(result.get::<String>().unwrap(), "{ n: 2 }:0");
        });
    }

    #[test]
    fn server_document_limits_apply_to_its_children_only() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            let server = ctx
                .eval(
                    r#"
                __msh.config.deepInspect = true;
                globalThis.makeHook = () => ({
                    [__msh.inspect.custom](depth, {maxArrayLength, maxStringLength}) {
                        return [depth, maxArrayLength, maxStringLength].join("/");
                    }
                });
                ({hook: makeHook(), text: "unabridged"})
            "#,
                )
                .unwrap();
            ctx.globals().set("server", mark_server(server, true).unwrap()).unwrap();
            let output: String = ctx
                .eval(
                    r#"
                __msh.inspect({server, own: makeHook()}, {depth: 0, maxArrayLength: 1, maxStringLength: 2})
            "#,
                )
                .unwrap();
            assert!(output.contains("hook: Infinity/Infinity/Infinity"), "{output}");
            assert!(output.contains("text: 'unabridged'"), "{output}");
            assert!(output.contains("own: -1/1/2"), "{output}");
        });
    }

    #[test]
    fn nested_custom_inspect_calls_share_the_stack_limit() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            let result = eval_user(
                &ctx,
                "let obj = { [__msh.inspect.custom](depth, opts, inspect) { return inspect(this); } }; try { __msh.inspect(obj); } catch (error) { error.name; }",
                "<test>",
            )
            .unwrap();
            assert_eq!(result.get::<String>().unwrap(), "RangeError");
        });
    }
}
