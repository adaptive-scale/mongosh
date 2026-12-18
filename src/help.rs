//! Shell documentation and the printable protocol used by the REPL.

use rquickjs::{
    function::{FuncArg, This},
    object::{Filter, Property},
    Array, Atom, Coerced, Constructor, Ctx, Function, Object, Result, Symbol, Value,
};

use crate::engine::msh;

const NAME_COLUMN: usize = 47;

fn symbol<'js>(ctx: &Ctx<'js>, name: &str) -> Result<Symbol<'js>> {
    let symbols: Object = msh(ctx).get("symbols")?;
    symbols.get(name)
}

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

fn format_help(value: Object<'_>) -> Result<String> {
    let config: Object = msh(value.ctx()).get("config")?;
    let colors = config.get::<_, Coerced<bool>>("colors")?.0;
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
    }
    Ok(lines.join("\n"))
}

fn spec_for<'js>(function: Function<'js>) -> Result<Object<'js>> {
    let specs: Object = msh(function.ctx()).get("helpSpecs")?;
    let get: Function = specs.get("get")?;
    get.call((This(specs), function))
}

fn help_callback<'js>(ctx: Ctx<'js>, FuncArg(function): FuncArg<Function<'js>>) -> Result<Object<'js>> {
    let ctor: Constructor = msh(&ctx).get("Help")?;
    ctor.construct((spec_for(function)?,))
}

fn inspect_help_callback(FuncArg(function): FuncArg<Function<'_>>) -> Result<String> {
    format_help(spec_for(function)?)
}

pub(crate) fn help_function(spec: Object<'_>) -> Result<Function<'_>> {
    let ctx = spec.ctx();
    let help = Function::new(ctx.clone(), help_callback)?.with_name("help")?;
    let printable = Function::new(ctx.clone(), help_callback)?;
    let inspect = Function::new(ctx.clone(), inspect_help_callback)?;
    let specs: Object = msh(ctx).get("helpSpecs")?;
    let set: Function = specs.get("set")?;
    for function in [&help, &printable, &inspect] {
        set.call::<_, ()>((This(specs.clone()), function.clone(), spec.clone()))?;
    }
    help.prop(symbol(ctx, "asPrintable")?, Property::from(printable))?;
    help.prop(symbol(ctx, "shellApiType")?, Property::from("Help"))?;
    help.prop(symbol(ctx, "inspectCustom")?, Property::from(inspect))?;
    Ok(help)
}

fn printable<'js>(value: Value<'js>) -> Result<Value<'js>> {
    if let Some(object) = value.as_object() {
        let method: Value = object.get(symbol(value.ctx(), "asPrintable")?)?;
        if let Some(method) = method.into_function() {
            return method.call((This(value),));
        }
    }
    Ok(value)
}

fn shell_type<'js>(ctx: Ctx<'js>, value: Value<'js>) -> Result<Value<'js>> {
    if let Some(object) = value.as_object() {
        let name: Value = object.get(symbol(&ctx, "shellApiType")?)?;
        if name.is_string() {
            return Ok(name);
        }
    }
    Ok(Value::new_null(ctx))
}

fn default_printable<'js>(ctx: Ctx<'js>, This(value): This<Object<'js>>) -> Result<Value<'js>> {
    if value.is_array() {
        let array: Object = ctx.globals().get("Array")?;
        let from: Function = array.get("from")?;
        return from.call((This(array), value));
    }
    let output = Object::new(ctx)?;
    for entry in value.own_props::<Atom, Value>(Filter::new().string().symbol().enum_only()) {
        let (key, value) = entry?;
        output.prop(key, Property::from(value).writable().enumerable().configurable())?;
    }
    Ok(output.into_value())
}

fn inspect_printable<'js>(This(value): This<Object<'js>>) -> Result<Value<'js>> {
    let method: Function = value.get(symbol(value.ctx(), "asPrintable")?)?;
    method.call((This(value),))
}

fn spec<'js>(ctx: &Ctx<'js>, help: Value<'js>, docs: Value<'js>, attr: Array<'js>) -> Result<Object<'js>> {
    let spec = Object::new(ctx.clone())?;
    spec.set("help", help)?;
    spec.set("docs", docs)?;
    spec.set("attr", attr)?;
    Ok(spec)
}

pub(crate) fn describe_class<'js>(ctx: Ctx<'js>, class: Object<'js>, description: Object<'js>) -> Result<Object<'js>> {
    let proto: Object = class.get("prototype")?;
    let kind: Value = description.get("type")?;
    let docs: Value = description.get("docs")?;
    let prefix = if description.get::<_, Coerced<bool>>("prefix")?.0 {
        description.get("prefix")?
    } else {
        kind.get::<Coerced<String>>()?
    };
    proto.prop(symbol(&ctx, "shellApiType")?, Property::from(kind).configurable())?;
    let attr = Array::new(ctx.clone())?;
    if let Some(methods) = description.get::<_, Option<Object>>("methods")? {
        let object: Object = ctx.globals().get("Object")?;
        let has_own: Function = object.get("hasOwn")?;
        for (index, entry) in methods.props::<String, Value>().enumerate() {
            let (name, description) = entry?;
            let item = Object::new(ctx.clone())?;
            item.set("name", name.as_str())?;
            item.set("description", description.clone())?;
            attr.set(index, item)?;
            let value: Value = proto.get(name.as_str())?;
            if let Some(function) = value.into_function() {
                if !has_own.call::<_, bool>((function.clone(), "help"))? {
                    let method_attr = Array::new(ctx.clone())?;
                    let item = Object::new(ctx.clone())?;
                    item.set("description", description)?;
                    method_attr.set(0, item)?;
                    let title = rquickjs::String::from_str(ctx.clone(), &format!("{}.{name}", prefix.0))?;
                    let help = spec(&ctx, title.into_value(), docs.clone(), method_attr)?;
                    function.prop("help", Property::from(help_function(help)?).configurable())?;
                }
            }
        }
    }
    let help = spec(&ctx, description.get("help")?, docs, attr)?;
    proto.prop("help", Property::from(help_function(help)?).writable().configurable())?;
    let as_printable = symbol(&ctx, "asPrintable")?;
    if !proto.contains_key(as_printable.clone())? {
        proto.prop(
            as_printable,
            Property::from(Function::new(ctx.clone(), default_printable)?).writable().configurable(),
        )?;
    }
    let inspect_custom = symbol(&ctx, "inspectCustom")?;
    if !description.get::<_, Coerced<bool>>("plain")?.0 && !proto.contains_key(inspect_custom.clone())? {
        proto.prop(inspect_custom, Property::from(Function::new(ctx, inspect_printable)?).writable().configurable())?;
    }
    Ok(class)
}

fn required<'js>(ctx: Ctx<'js>, args: Object<'js>, count: usize, name: String) -> Result<()> {
    for index in 0..count {
        if args.get::<_, Value>(index as u32)?.is_undefined() {
            let invalid_input: Function = msh(&ctx).get("invalidInput")?;
            let error = invalid_input.call((format!("Missing required argument at position {index} ({name})"),))?;
            return Err(ctx.throw(error));
        }
    }
    Ok(())
}

fn compact(object: Object<'_>) -> Result<Object<'_>> {
    let out = Object::new(object.ctx().clone())?;
    for key in object.keys::<Atom>() {
        let key = key?;
        if !object.get::<_, Value>(key.clone())?.is_undefined() {
            out.set(key.clone(), object.get::<_, Value>(key)?)?;
        }
    }
    Ok(out)
}

fn pick<'js>(ctx: Ctx<'js>, options: Value<'js>, keys: Array<'js>) -> Result<Object<'js>> {
    let out = Object::new(ctx)?;
    if let Some(options) = options.as_object().filter(|_| !options.is_function()) {
        for key in keys.iter::<Value>() {
            let key = Atom::from_value(options.ctx().clone(), &key?)?;
            if !options.get::<_, Value>(key.clone())?.is_undefined() {
                out.set(key.clone(), options.get::<_, Value>(key)?)?;
            }
        }
    }
    Ok(out)
}

pub fn register<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let global = ctx.globals();
    let internals = msh(ctx);
    let weak_map: Constructor = global.get("WeakMap")?;
    internals.prop("helpSpecs", Property::from(weak_map.construct::<_, Object>(())?))?;
    let proto = Object::new(ctx.clone())?;
    proto.prop(
        symbol(ctx, "asPrintable")?,
        Property::from(Function::new(ctx.clone(), |This(value): This<Value<'js>>| value)?).writable().configurable(),
    )?;
    proto.prop(
        "toString",
        Property::from(Function::new(ctx.clone(), |This(value)| format_help(value))?.with_name("toString")?)
            .writable()
            .configurable(),
    )?;
    proto.prop(symbol(ctx, "shellApiType")?, Property::from("Help"))?;
    let ctor = Constructor::new_prototype(ctx, proto, help_value)?.into_inner().with_name("Help")?;
    internals.set("Help", ctor)?;

    macro_rules! def {
        ($($name:literal => $func:expr),* $(,)?) => {
            $(internals.set($name, Function::new(ctx.clone(), $func)?)?;)*
        };
    }
    def! {
        "formatHelp" => format_help,
        "helpFunction" => help_function,
        "describeClass" => describe_class,
        "printable" => printable,
        "typeOf" => shell_type,
        "required" => required,
        "compact" => compact,
        "pick" => pick,
    }
    let classes: Object = internals.get("bsonClasses")?;
    for entry in classes.props::<String, Object>() {
        let (name, class) = entry?;
        let spec = Object::new(ctx.clone())?;
        spec.set("help", format!("The {name} BSON Class"))?;
        spec.set("docs", format!("https://mongodb.github.io/node-mongodb-native/Next/classes/BSON.{name}.html"))?;
        let help = help_function(spec)?;
        class.prop("help", Property::from(help.clone()).writable().configurable())?;
        class.get::<_, Object>("prototype")?.prop("help", Property::from(help).writable().configurable())?;
    }
    for entry in internals.get::<_, Object>("bsonAliases")?.props::<String, String>() {
        let (alias, name) = entry?;
        let help: Function = classes.get::<_, Object>(name)?.get("help")?;
        global.get::<_, Object>(alias)?.prop("help", Property::from(help).writable().configurable())?;
    }
    let docs = Object::new(ctx.clone())?;
    docs.set("manual", "https://mongodb.com/docs/manual/reference/method")?;
    docs.set("shell", "https://github.com/adaptive-scale/mongo-sh")?;
    internals.set("docs", docs)
}
