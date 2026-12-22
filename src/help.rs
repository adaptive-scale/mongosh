//! Shell documentation and the printable protocol used by the REPL.

use std::{
    cell::{OnceCell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use rquickjs::{
    function::{FuncArg, This},
    object::Property,
    Array, Coerced, Constructor, Ctx, Function, Object, Result, Value,
};

use crate::{
    classes::ShellClass,
    js::{install, js_state, state, Builtin, ShellSymbol},
};

mod methods;
pub(crate) use methods::completion_result;

/// Base address of the pages that method help links to.
pub(crate) const MANUAL: &str = "https://mongodb.com/docs/manual/reference/method";
pub(crate) const REPOSITORY: &str = "https://github.com/adaptive-scale/mongosh";

const NAME_COLUMN: usize = 47;

fn help_value<'js>(ctx: Ctx<'js>, spec: Object<'js>) -> Result<Object<'js>> {
    let value = Object::new(ctx.clone())?;
    value.set("help", spec.get::<_, Value>("help")?)?;
    value.set("docs", spec.get::<_, Value>("docs")?)?;
    let attr: Coerced<bool> = spec.get("attr")?;
    if attr.0 {
        value.set("attr", spec.get::<_, Value>("attr")?)?;
    } else {
        value.set("attr", Array::new(ctx)?)?;
    }
    Ok(value)
}

pub(crate) fn format_help(value: Object<'_>) -> Result<String> {
    let colors = crate::shell::config::startup(value.ctx()).colors;
    let paint = |text: &str, codes: &str| {
        if colors {
            format!("\x1b[{codes}m{text}\x1b[0m")
        } else {
            text.to_owned()
        }
    };
    let mut lines = Vec::new();
    if value.get::<_, Coerced<bool>>("help")?.0 {
        let Coerced(help): Coerced<String> = value.get("help")?;
        lines.push(paint(&format!("\n  {help}:\n"), "1m\x1b[33"));
    }
    for entry in value.get::<_, Array>("attr")?.iter::<Object>() {
        let entry = entry?;
        let has_name = entry.get::<_, Coerced<bool>>("name")?.0;
        if !entry.get::<_, Coerced<bool>>("description")?.0 {
            continue;
        }
        let Coerced(description): Coerced<String> = entry.get("description")?;
        if has_name {
            let Coerced(name): Coerced<String> = entry.get("name")?;
            let head = format!("    {name}");
            let pad = NAME_COLUMN.saturating_sub(head.encode_utf16().count()).max(1);
            let mut description = description.split('\n');
            lines.push(format!("{head}{}{first}", " ".repeat(pad), first = description.next().unwrap_or_default()));
            let indent = " ".repeat(NAME_COLUMN);
            lines.extend(description.map(|line| format!("{indent}{line}")));
            if entry.get::<_, Coerced<bool>>("gap")?.0 {
                lines.push(String::new());
            }
        } else {
            lines.push(format!("  {description}"));
        }
    }
    if value.get::<_, Coerced<bool>>("docs")?.0 {
        let Coerced(docs): Coerced<String> = value.get("docs")?;
        lines.push(format!("\n  {} {}", paint("For more information on usage:", "1"), paint(&docs, "1m\x1b[32"),));
    } else if !lines.is_empty() {
        lines.push(String::new());
    }
    Ok(lines.join("\n"))
}

/// The help of one method, built when a script first asks for it.
struct MethodHelp<'js> {
    title: String,
    docs: Value<'js>,
    description: Value<'js>,
    resolved: OnceCell<Object<'js>>,
}

impl<'js> MethodHelp<'js> {
    /// The callable, printable and inspector views share the same object.
    fn resolve(&self) -> Result<Object<'js>> {
        if let Some(resolved) = self.resolved.get() {
            return Ok(resolved.clone());
        }
        let ctx = self.docs.ctx();
        let attributes = Array::new(ctx.clone())?;
        let item = Object::new(ctx.clone())?;
        // User code may have changed the prototypes since method registration.
        item.prop("description", Property::from(self.description.clone()).writable().enumerable().configurable())?;
        attributes.as_object().prop(0_u32, Property::from(item).writable().enumerable().configurable())?;
        let resolved = Object::new_proto(ctx.clone(), None)?;
        resolved.set("help", self.title.as_str())?;
        resolved.set("docs", self.docs.clone())?;
        resolved.set("attr", attributes)?;
        Ok(self.resolved.get_or_init(|| resolved).clone())
    }
}

#[derive(Clone)]
enum Spec<'js> {
    Ready(Object<'js>),
    Method(Rc<MethodHelp<'js>>),
}

#[derive(Default)]
struct HelpState<'js> {
    /// What each help function describes.
    specs: RefCell<HashMap<Value<'js>, Spec<'js>>>,
    /// What each documented method returns, for completion.
    results: RefCell<HashMap<Value<'js>, methods::ReturnKind>>,
}

js_state!(HelpState);

fn spec_for<'js>(function: &Function<'js>) -> Result<Object<'js>> {
    let spec = state::<HelpState>(function.ctx()).specs.borrow().get(function.as_value()).cloned();
    match spec.expect("help functions are registered when they are created") {
        Spec::Ready(spec) => Ok(spec),
        Spec::Method(method) => method.resolve(),
    }
}

fn help_callback<'js>(ctx: Ctx<'js>, FuncArg(function): FuncArg<Function<'js>>) -> Result<Object<'js>> {
    let ctor = ShellClass::Help.constructor(&ctx);
    ctor.construct((spec_for(&function)?,))
}

fn inspect_help_callback(FuncArg(function): FuncArg<Function<'_>>) -> Result<String> {
    format_help(spec_for(&function)?)
}

fn help_function<'js>(ctx: &Ctx<'js>, spec: Spec<'js>) -> Result<Function<'js>> {
    let help = Function::new(ctx.clone(), help_callback)?.with_name("help")?;
    let printable = Function::new(ctx.clone(), help_callback)?;
    let inspect = Function::new(ctx.clone(), inspect_help_callback)?;
    for function in [&help, &printable, &inspect] {
        state::<HelpState>(ctx).specs.borrow_mut().insert(function.clone().into_value(), spec.clone());
    }
    help.prop(ShellSymbol::Printable.get(ctx), Property::from(printable))?;
    help.prop(ShellSymbol::ApiType.get(ctx), Property::from("Help"))?;
    help.prop(ShellSymbol::Inspect.get(ctx), Property::from(inspect))?;
    Ok(help)
}

pub(crate) fn help_with_metadata(spec: Object<'_>) -> Result<Function<'_>> {
    let help = help_function(spec.ctx(), Spec::Ready(spec.clone()))?;
    for key in ["help", "docs", "attr"] {
        help.prop(key, Property::from(spec.get::<_, Value>(key)?).configurable())?;
    }
    Ok(help)
}

pub(crate) fn attach_help<'js>(
    function: &Function<'js>,
    title: &str,
    docs: Option<&str>,
    description: Option<&str>,
) -> Result<()> {
    let ctx = function.ctx();
    let attr = Array::new(ctx.clone())?;
    if let Some(description) = description {
        let item = Object::new(ctx.clone())?;
        item.set("name", Value::new_undefined(ctx.clone()))?;
        item.set("description", description)?;
        attr.set(0, item)?;
    }
    let spec = Object::new(ctx.clone())?;
    spec.set("help", title)?;
    if let Some(docs) = docs {
        spec.set("docs", docs)?;
    }
    spec.set("attr", attr)?;
    function.prop("help", Property::from(help_with_metadata(spec)?).writable().enumerable().configurable())
}

pub(crate) fn printable<'js>(value: Value<'js>) -> Result<Value<'js>> {
    if let Some(object) = value.as_object() {
        let method: Value = object.get(ShellSymbol::Printable.get(value.ctx()))?;
        if let Some(method) = method.into_function() {
            return method.call((This(value),));
        }
    }
    Ok(value)
}

pub(crate) fn shell_type<'js>(value: &Value<'js>) -> Result<Value<'js>> {
    if let Some(object) = value.as_object() {
        let name: Value = object.get(ShellSymbol::ApiType.get(value.ctx()))?;
        if name.is_string() {
            return Ok(name);
        }
    }
    Ok(Value::new_null(value.ctx().clone()))
}

fn default_printable<'js>(ctx: Ctx<'js>, This(value): This<Object<'js>>) -> Result<Value<'js>> {
    if value.is_array() {
        let array: Object = Builtin::Array.get(&ctx)?;
        let from: Function = array.get("from")?;
        return from.call((This(array), value));
    }
    Ok(crate::js::without(&value, &[])?.into_value())
}

fn inspect_printable<'js>(This(value): This<Object<'js>>) -> Result<Value<'js>> {
    let method: Function = value.get(ShellSymbol::Printable.get(value.ctx()))?;
    method.call((This(value),))
}

fn spec_object<'js>(ctx: &Ctx<'js>, help: Value<'js>, docs: Value<'js>, attr: Array<'js>) -> Result<Object<'js>> {
    let spec = Object::new(ctx.clone())?;
    spec.set("help", help)?;
    spec.set("docs", docs)?;
    spec.set("attr", attr)?;
    Ok(spec)
}

pub(crate) fn describe_class<'js>(ctx: Ctx<'js>, class: Object<'js>, description: Object<'js>) -> Result<Object<'js>> {
    let proto: Object = class.get("prototype")?;
    let kind: Value = description.get("type")?;
    let receiver = kind.as_string().map(|name| name.to_string()).transpose()?.unwrap_or_default();
    let docs: Value = description.get("docs")?;
    let prefix = if description.get::<_, Coerced<bool>>("prefix")?.0 {
        description.get("prefix")?
    } else {
        kind.get::<Coerced<String>>()?
    };
    proto.prop(ShellSymbol::ApiType.get(&ctx), Property::from(kind).configurable())?;
    let attr = Array::new(ctx.clone())?;
    if let Some(methods) = description.get::<_, Option<Object>>("methods")? {
        let object: Object = Builtin::Object.get(&ctx)?;
        let has_own: Function = object.get("hasOwn")?;
        for (index, entry) in methods.props::<String, Value>().enumerate() {
            let (name, description) = entry?;
            let item = Object::new(ctx.clone())?;
            item.set("name", name.as_str())?;
            item.set("description", description.clone())?;
            attr.set(index, item)?;
            let value: Value = proto.get(name.as_str())?;
            if let Some(function) = value.into_function() {
                methods::record(&receiver, &name, &function);
                if !has_own.call::<_, bool>((function.clone(), "help"))? {
                    let help = MethodHelp {
                        title: format!("{}.{name}", prefix.0),
                        docs: docs.clone(),
                        description,
                        resolved: OnceCell::new(),
                    };
                    let help = help_function(&ctx, Spec::Method(Rc::new(help)))?;
                    function.prop("help", Property::from(help).configurable())?;
                }
            }
        }
    }
    let help = spec_object(&ctx, description.get("help")?, docs, attr)?;
    proto.prop("help", Property::from(help_function(&ctx, Spec::Ready(help))?).writable().configurable())?;
    let as_printable = ShellSymbol::Printable.get(&ctx);
    if !proto.contains_key(as_printable.clone())? {
        proto.prop(
            as_printable,
            Property::from(Function::new(ctx.clone(), default_printable)?).writable().configurable(),
        )?;
    }
    let inspect_custom = ShellSymbol::Inspect.get(&ctx);
    if !description.get::<_, Coerced<bool>>("plain")?.0 && !proto.contains_key(inspect_custom.clone())? {
        proto.prop(inspect_custom, Property::from(Function::new(ctx, inspect_printable)?).writable().configurable())?;
    }
    Ok(class)
}

pub fn register<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let global = ctx.globals();
    install(ctx, HelpState::default())?;
    let proto = Object::new(ctx.clone())?;
    proto.prop(
        ShellSymbol::Printable.get(ctx),
        Property::from(Function::new(ctx.clone(), |This(value): This<Value<'js>>| value)?).writable().configurable(),
    )?;
    proto.prop(
        "toString",
        Property::from(Function::new(ctx.clone(), |This(value)| format_help(value))?.with_name("toString")?)
            .writable()
            .configurable(),
    )?;
    proto.prop(ShellSymbol::ApiType.get(ctx), Property::from("Help"))?;
    let ctor = Constructor::new_prototype(ctx, proto, help_value)?.into_inner().with_name("Help")?;
    ShellClass::Help.define(ctx, ctor)?;

    let classes = crate::bson_bindings::value_classes(ctx);
    for entry in classes.props::<String, Object>() {
        let (name, class) = entry?;
        let spec = Object::new(ctx.clone())?;
        spec.set("help", format!("The {name} BSON Class"))?;
        spec.set("docs", format!("https://mongodb.github.io/node-mongodb-native/Next/classes/BSON.{name}.html"))?;
        let help = help_function(ctx, Spec::Ready(spec))?;
        class.prop("help", Property::from(help.clone()).writable().configurable())?;
        class.get::<_, Object>("prototype")?.prop("help", Property::from(help).writable().configurable())?;
    }
    for (alias, name) in crate::bson_bindings::DOCUMENTED_GLOBALS {
        let help: Function = classes.get::<_, Object>(name)?.get("help")?;
        global.get::<_, Object>(alias)?.prop("help", Property::from(help).writable().configurable())?;
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn deferred_method_help_keeps_its_descriptor_and_shared_attributes() {
    let engine = crate::engine::Engine::new().unwrap();
    engine.expose_internals();
    engine.context().with(|ctx| {
        let unchanged: bool = ctx
            .eval(
                r#"
            (() => {
                const method = internals.Collection.prototype.find;
                const descriptor = Object.getOwnPropertyDescriptor(method, 'help');
                const callable = method.help;
                function unexpectedSetter() { throw Error('help called an inherited setter'); }
                Object.defineProperty(Object.prototype, 'description', {set: unexpectedSetter, configurable: true});
                Object.defineProperty(Array.prototype, 0, {set: unexpectedSetter, configurable: true});
                let first, second;
                try {
                    first = callable();
                    second = callable[Symbol.for('@@mongosh.asPrintable')]();
                } finally {
                    delete Object.prototype.description;
                    delete Array.prototype[0];
                }
                return descriptor.value === callable && descriptor.configurable &&
                    !descriptor.writable && !descriptor.enumerable &&
                    first.help === 'Collection.find' && first.attr === second.attr &&
                    first.attr[0].description.includes('cursor') && method.help === callable;
            })()
        "#,
            )
            .unwrap();
        assert!(unchanged);
    });
}
