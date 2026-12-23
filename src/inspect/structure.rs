use std::{collections::HashSet, sync::LazyLock};

use regex::Regex;
use rquickjs::{function::This, Array, Coerced, Ctx, Error, Function, IntoJs, Object, Result, Symbol, Value};

use super::{js_text, layout, text, Compact, Inspector};
use crate::js::{
    array, call, install, instance_of, js_state,
    properties::{own_named_property, own_property},
    stack::StackBudget,
    state, unless_thrown, Builtin, Intrinsics,
};

mod entries;

struct Shape<'js> {
    keys: Vec<Value<'js>>,
    open: String,
    close: char,
    base: String,
    contents: Contents,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Contents {
    Properties,
    Array,
    TypedArray,
    ArrayBuffer,
    SharedArrayBuffer,
    DataView,
    Set,
    Map,
    Promise,
    Unknown,
}

impl Contents {
    fn is_array(self) -> bool {
        matches!(self, Self::Array | Self::TypedArray)
    }
}

enum Display<'js> {
    Complete(String),
    Expand(Shape<'js>),
}

fn prototype<'js>(ctx: &Ctx<'js>, object: &Object<'js>) -> Result<Option<Object<'js>>> {
    Intrinsics::get(ctx).prototype_of(object.clone())
}

fn global_prototype<'js>(ctx: &Ctx<'js>, name: &str) -> Result<Object<'js>> {
    ctx.globals().get::<_, Object>(name)?.get("prototype")
}

fn method_on<'js>(obj: &Object<'js>, class: &str, name: &str) -> Result<Function<'js>> {
    global_prototype(obj.ctx(), class)?.get(name)
}

fn object_tag(obj: &Object<'_>) -> Result<String> {
    method_on(obj, "Object", "toString")?.call((This(obj.clone()),))
}

fn captured<'js>(obj: &Object<'js>, key: &str) -> Result<Function<'js>> {
    state::<Methods>(obj.ctx()).0.get(key)
}

fn brand<'js>(obj: &Object<'js>, name: &str) -> Result<Option<Value<'js>>> {
    unless_thrown(obj.ctx(), captured(obj, name)?.call((This(obj.clone()),)))
}

fn weak_collection(obj: &Object<'_>, class: &str) -> Result<bool> {
    let candidate = Object::new(obj.ctx().clone())?;
    let result = method_on(obj, class, "has")?.call::<_, Value>((This(obj.clone()), candidate));
    Ok(unless_thrown(obj.ctx(), result)?.is_some())
}

fn boxed<'js>(obj: &Object<'js>) -> Result<Option<(&'static str, Value<'js>)>> {
    for class in ["Number", "String", "Boolean", "BigInt", "Symbol"] {
        let value = method_on(obj, class, "valueOf")?.call((This(obj.clone()),));
        if let Some(value) = unless_thrown(obj.ctx(), value)? {
            return Ok(Some((class, value)));
        }
    }
    Ok(None)
}

fn constructor_name(obj: &Object<'_>, state: &Inspector<'_>, depth: usize) -> Result<Option<String>> {
    let ctx = obj.ctx();
    let mut next = Some(obj.clone());
    let mut first = None;
    let mut visited = HashSet::new();
    while let Some(current) = next {
        if !visited.insert(current.clone()) {
            break;
        }
        if let Some(property) = own_named_property(&current, "constructor")? {
            let constructor = property.value;
            if let Some(constructor) = constructor.as_function() {
                let name: Value = constructor.get("name")?;
                if name
                    .as_string()
                    .map(|name| name.to_string().map(|name| !name.is_empty()))
                    .transpose()?
                    .unwrap_or(true)
                    && unless_thrown(ctx, instance_of(obj, constructor))?.unwrap_or(false)
                {
                    return Ok(Some(js_text(name)?));
                }
            }
        }
        next = prototype(ctx, &current)?;
        if visited.len() == 1 {
            first.clone_from(&next);
        }
    }
    let Some(first) = first else { return Ok(None) };
    let tag = object_tag(obj)?;
    let tag = tag.strip_prefix("[object ").and_then(|tag| tag.strip_suffix(']')).unwrap_or(&tag);
    if state.over_depth(depth) || StackBudget::exceeded() {
        return Ok(Some(format!("{tag} <Complex prototype>")));
    }
    let name = constructor_name(&first, state, depth + 1)?.unwrap_or_else(|| "[Object: null prototype] {}".into());
    Ok(Some(format!("{tag} <{name}>")))
}

fn prefix(constructor: Option<&str>, tag: &str, fallback: &str, size: &str) -> String {
    match constructor {
        None if !tag.is_empty() && fallback != tag => format!("[{fallback}{size}: null prototype] [{tag}] "),
        None => format!("[{fallback}{size}: null prototype] "),
        Some(name) if tag.strip_prefix("Intl.") == Some(name) => format!("{tag}{size} "),
        Some(name) if !tag.is_empty() && name != tag => format!("{name}{size} [{tag}] "),
        Some(name) => format!("{name}{size} "),
    }
}

fn keys<'js>(value: &Object<'js>, hidden: bool) -> Result<Vec<Value<'js>>> {
    let object: Object = Builtin::Object.get(value.ctx())?;
    let symbols: Array = call(&object, "getOwnPropertySymbols", (value.clone(),))?;
    let names = if hidden {
        call::<Array>(&object, "getOwnPropertyNames", (value.clone(),))?
    } else {
        match captured(value, "objectKeys")?.call::<_, Array>((value.clone(),)) {
            Err(Error::Exception) => {
                value.ctx().catch();
                call(&object, "getOwnPropertyNames", (value.clone(),))?
            }
            result => result?,
        }
    };
    let mut keys = names.iter::<Value>().collect::<Result<Vec<_>>>()?;
    let enumerable = method_on(value, "Object", "propertyIsEnumerable")?;
    for symbol in symbols.iter::<Value>() {
        let symbol = symbol?;
        if hidden || enumerable.call::<_, bool>((This(value.clone()), symbol.clone()))? {
            keys.push(symbol);
        }
    }
    Ok(keys)
}

fn array_index(value: &Value<'_>) -> Option<u32> {
    let value = value.as_string()?.to_string().ok()?;
    value.parse::<u32>().ok().filter(|index| *index != u32::MAX && index.to_string() == value)
}

fn equals_string(key: &Value<'_>, expected: &str) -> bool {
    key.as_string().and_then(|string| string.to_string().ok()).is_some_and(|string| string == expected)
}

fn nonindex_keys<'js>(value: &Object<'js>, hidden: bool) -> Result<Vec<Value<'js>>> {
    Ok(keys(value, hidden)?
        .into_iter()
        .filter(|key| (hidden || !equals_string(key, "length")) && array_index(key).is_none())
        .collect())
}

fn function_base(value: &Object<'_>, constructor: Option<&str>, tag: &str) -> Result<String> {
    static CLASS_WITH_SUPER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\s+[^(]*?\s+extends\s+[^(]*?\{").unwrap());
    let source: String = captured(value, "functionToString")?.call((This(value.clone()),))?;
    let class = source.strip_prefix("class").and_then(|source| source.strip_suffix('}')).is_some_and(|source| {
        source.find('{').is_some_and(|offset| !source[..offset].contains('(') || CLASS_WITH_SUPER.is_match(source))
    });
    let name: Value = value.get("name")?;
    if class {
        let has_name: bool = method_on(value, "Object", "hasOwnProperty")?.call((This(value.clone()), "name"))?;
        let name = if has_name && name.get::<Coerced<bool>>()?.0 { js_text(name)? } else { "(anonymous)".into() };
        let mut base = format!("class {name}");
        if let Some(constructor) = constructor.filter(|name| *name != "Function") {
            base.push_str(&format!(" [{constructor}]"));
        }
        if !tag.is_empty() && constructor != Some(tag) {
            base.push_str(&format!(" [{tag}]"));
        }
        if constructor.is_none() {
            base.push_str(" extends [null prototype]");
        } else if let Some(parent) = prototype(value.ctx(), value)? {
            let name: Value = parent.get("name")?;
            if name.get::<Coerced<bool>>()?.0 {
                base.push_str(&format!(" extends {}", js_text(name)?));
            }
        }
        return Ok(format!("[{base}]"));
    }
    let kind = if source.starts_with("async function*") || source.starts_with("async *") {
        "AsyncGeneratorFunction"
    } else if source.starts_with("async") {
        "AsyncFunction"
    } else if source.starts_with('*')
        || source.strip_prefix("function").is_some_and(|rest| rest.trim_start().starts_with('*'))
    {
        "GeneratorFunction"
    } else {
        "Function"
    };
    let mut base = format!("[{kind}");
    if constructor.is_none() {
        base.push_str(" (null prototype)");
    }
    match name.as_string().map(rquickjs::String::to_string).transpose()?.filter(|name| !name.is_empty()) {
        Some(name) => base.push_str(&format!(": {name}")),
        None => base.push_str(" (anonymous)"),
    }
    base.push(']');
    if let Some(constructor) = constructor.filter(|name| *name != kind) {
        base.push_str(&format!(" {constructor}"));
    }
    if !tag.is_empty() && constructor != Some(tag) {
        base.push_str(&format!(" [{tag}]"));
    }
    Ok(base)
}

fn error_base<'js>(
    value: &Object<'js>,
    constructor: Option<&str>,
    indentation: usize,
    keys: &mut Vec<Value<'js>>,
) -> Result<String> {
    keys.retain(|key| !["name", "message", "stack"].iter().any(|name| equals_string(key, name)));
    for key in ["cause", "errors"] {
        if value.contains_key(key)? && !keys.iter().any(|entry| equals_string(entry, key)) {
            keys.push(key.into_js(value.ctx())?);
        }
    }
    let name: Value = value.get("name")?;
    let name = if name.is_null() || name.is_undefined() { "Error".into() } else { js_text(name)? };
    let message: Value = value.get("message")?;
    let message = if message.is_null() || message.is_undefined() { String::new() } else { js_text(message)? };
    let head = if message.is_empty() { name.clone() } else { format!("{name}: {message}") };
    let stack =
        value.get::<_, Value>("stack")?.into_string().map(|stack| stack.to_string()).transpose()?.unwrap_or_default();
    let stack = if stack.trim_end().is_empty() { head.as_str() } else { stack.trim_end() };
    let class = constructor.filter(|constructor| *constructor != name && stack.starts_with(&head));
    let stack = if let Some(class) = class {
        let label = if name == "Error" { class.to_owned() } else { format!("{class} [{name}]") };
        format!("{label}{}", &stack[name.len()..])
    } else {
        stack.to_owned()
    };
    let stack = if stack.contains("\n    at") { stack } else { format!("[{stack}]") };
    Ok(text::line_indent(&stack, indentation))
}

fn opening(constructor: Option<&str>, tag: &str, fallback: &str) -> String {
    format!("{}{{", prefix(constructor, tag, fallback, ""))
}

/// A value that is shown by its text, followed by any properties.
fn with_base(base: String, keys: Vec<Value<'_>>) -> Display<'_> {
    if keys.is_empty() {
        return Display::Complete(base);
    }
    Display::Expand(Shape { keys, open: "{".into(), close: '}', base, contents: Contents::Properties })
}

/// A value that is shown by its properties alone.
fn plain(open: String, keys: Vec<Value<'_>>) -> Display<'_> {
    if keys.is_empty() {
        return Display::Complete(format!("{open}}}"));
    }
    Display::Expand(Shape { keys, open, close: '}', base: String::new(), contents: Contents::Properties })
}

impl<'js> Inspector<'js> {
    fn iterable_shape(
        &self,
        value: &Object<'js>,
        constructor: Option<&str>,
        tag: &str,
    ) -> Result<Option<Display<'js>>> {
        let (contents, fallback, size, keys, open, close) = if value.is_array() {
            let length = value.get::<_, Value>("length")?;
            (
                Contents::Array,
                "Array".into(),
                js_text(length)?,
                nonindex_keys(value, self.settings.show_hidden)?,
                '[',
                ']',
            )
        } else if let Some(size) = brand(value, "setSize")? {
            (Contents::Set, "Set".into(), js_text(size)?, keys(value, self.settings.show_hidden)?, '{', '}')
        } else if let Some(size) = brand(value, "mapSize")? {
            (Contents::Map, "Map".into(), js_text(size)?, keys(value, self.settings.show_hidden)?, '{', '}')
        } else {
            let tag: Value = captured(value, "typedArrayTag")?.call((This(value.clone()),))?;
            if tag.is_undefined() {
                return Ok(None);
            }
            (
                Contents::TypedArray,
                js_text(tag)?,
                js_text(value.get("length")?)?,
                nonindex_keys(value, self.settings.show_hidden)?,
                '[',
                ']',
            )
        };
        let open = if contents == Contents::Array && constructor == Some("Array") && tag.is_empty() {
            open.to_string()
        } else {
            format!("{}{open}", prefix(constructor, tag, &fallback, &format!("({size})")))
        };
        if size == "0" && keys.is_empty() {
            return Ok(Some(Display::Complete(format!("{open}{close}"))));
        }
        Ok(Some(Display::Expand(Shape { keys, open, close, base: String::new(), contents })))
    }

    fn shape(&self, value: &Object<'js>, constructor: Option<&str>, tag: &str, depth: usize) -> Result<Display<'js>> {
        let symbols: Object = Builtin::Symbol.get(&self.ctx)?;
        if constructor.is_none() || value.contains_key(symbols.get::<_, Symbol>("iterator")?)? {
            if let Some(shape) = self.iterable_shape(value, constructor, tag)? {
                return Ok(shape);
            }
        }
        let keys = keys(value, self.settings.show_hidden)?;
        if value.is_function() {
            let base = function_base(value, constructor, tag)?;
            return if keys.is_empty() {
                Ok(Display::Complete(self.stylize(&base, "special")?))
            } else {
                Ok(with_base(base, keys))
            };
        }
        if constructor == Some("Object") {
            let open = if object_tag(value)? == "[object Arguments]" {
                "[Arguments] {".to_owned()
            } else if tag.is_empty() {
                "{".to_owned()
            } else {
                opening(constructor, tag, "Object")
            };
            return Ok(plain(open, keys));
        }
        if value != &global_prototype(&self.ctx, "RegExp")? && brand(value, "regexpSource")?.is_some() {
            return self.regexp_shape(value, constructor, tag, depth, keys);
        }
        if let Some(time) = brand(value, "dateGetTime")? {
            return self.date_shape(value, constructor, &time, keys);
        }
        if value.as_value().is_error() {
            let mut keys = keys;
            return Ok(match unless_thrown(&self.ctx, error_base(value, constructor, self.indentation, &mut keys))? {
                Some(base) => with_base(base, keys),
                None => Display::Complete("[object Error]".into()),
            });
        }
        if let Some((contents, name)) = self.opaque_contents(value)? {
            let open = opening(constructor, tag, name);
            return Ok(Display::Expand(Shape { keys, open, close: '}', base: String::new(), contents }));
        }
        if let Some((kind, primitive)) = boxed(value)? {
            return self.boxed_shape(kind, primitive, constructor, tag, keys);
        }
        Ok(plain(opening(constructor, tag, "Object"), keys))
    }

    fn regexp_shape(
        &self,
        value: &Object<'js>,
        constructor: Option<&str>,
        tag: &str,
        depth: usize,
        keys: Vec<Value<'js>>,
    ) -> Result<Display<'js>> {
        let mut base: String = captured(value, "regexpToString")?.call((This(value.clone()),))?;
        let prefix = prefix(constructor, tag, "RegExp", "");
        if prefix != "RegExp " {
            base = prefix + &base;
        }
        if keys.is_empty() || self.over_depth(depth) {
            return Ok(Display::Complete(self.stylize(&base, "regexp")?));
        }
        Ok(with_base(base, keys))
    }

    fn date_shape(
        &self,
        value: &Object<'js>,
        constructor: Option<&str>,
        time: &Value<'js>,
        keys: Vec<Value<'js>>,
    ) -> Result<Display<'js>> {
        if time.as_number().is_some_and(f64::is_nan) {
            return Ok(Display::Complete(self.stylize("Invalid Date", "date")?));
        }
        let date: Object = Builtin::Date.get(&self.ctx)?;
        let date: String =
            date.get::<_, Object>("prototype")?.get::<_, Function>("toISOString")?.call((This(value.clone()),))?;
        if constructor.is_none() {
            return Ok(Display::Complete(format!("[Date: null prototype] {date}")));
        }
        if !self.settings.node_dates {
            return Ok(Display::Complete(format!("ISODate('{date}')")));
        }
        Ok(with_base(self.stylize(&date, "date")?, keys))
    }

    /// The objects whose contents are not properties, with the name of their class.
    fn opaque_contents(&self, value: &Object<'js>) -> Result<Option<(Contents, &'static str)>> {
        Ok(if brand(value, "bufferByteLength")?.is_some() {
            Some((Contents::ArrayBuffer, "ArrayBuffer"))
        } else if brand(value, "sharedBufferByteLength")?.is_some() {
            Some((Contents::SharedArrayBuffer, "SharedArrayBuffer"))
        } else if brand(value, "dataViewBuffer")?.is_some() {
            Some((Contents::DataView, "DataView"))
        } else if instance_of(value, &Builtin::Promise.get(&self.ctx)?)? {
            Some((Contents::Promise, "Promise"))
        } else if weak_collection(value, "WeakSet")? {
            Some((Contents::Unknown, "WeakSet"))
        } else if weak_collection(value, "WeakMap")? {
            Some((Contents::Unknown, "WeakMap"))
        } else {
            None
        })
    }

    fn boxed_shape(
        &self,
        kind: &str,
        primitive: Value<'js>,
        constructor: Option<&str>,
        tag: &str,
        mut keys: Vec<Value<'js>>,
    ) -> Result<Display<'js>> {
        let mut base = format!("[{kind}");
        if Some(kind) != constructor {
            base.push_str(&format!(" ({})", constructor.unwrap_or("null prototype")));
        }
        base.push_str(&format!(": {}]", self.primitive(primitive, false)?));
        if !tag.is_empty() && Some(tag) != constructor {
            base.push_str(&format!(" [{tag}]"));
        }
        if kind == "String" {
            keys.retain(|key| array_index(key).is_none());
        }
        Ok(with_base(self.stylize(&base, &kind.to_lowercase())?, keys))
    }

    /// The `Symbol.toStringTag` of a value, unless it shows as a property anyway.
    fn own_tag(&self, value: &Object<'js>) -> Result<String> {
        let symbols: Object = Builtin::Symbol.get(&self.ctx)?;
        let tag_symbol: Symbol = symbols.get("toStringTag")?;
        let tag: Value = value.get(tag_symbol.clone())?;
        let mut tag = tag.into_string().map(|tag| tag.to_string()).transpose()?.unwrap_or_default();
        if !tag.is_empty()
            && method_on(value, "Object", "propertyIsEnumerable")?.call::<_, bool>((This(value.clone()), tag_symbol))?
        {
            tag.clear();
        }
        Ok(tag)
    }

    fn is_stack_overflow(&self, error: &Value<'js>) -> Result<bool> {
        let Some(error) = error.as_object() else { return Ok(false) };
        Ok(instance_of(error, &Builtin::RangeError.get(&self.ctx)?)?
            || js_text(error.get("message")?)?.to_ascii_lowercase().contains("stack"))
    }

    pub(super) fn raw(&mut self, value: &Object<'js>, depth: usize) -> Result<String> {
        let constructor = constructor_name(value, self, depth)?;
        let ctor = constructor.as_deref();
        let tag = self.own_tag(value)?;
        let mut shape = match self.shape(value, ctor, &tag, depth)? {
            Display::Complete(text) => return Ok(text),
            Display::Expand(shape) => shape,
        };
        let name = prefix(ctor, &tag, "Object", "");
        let name = name.trim_end();
        if self.over_depth(depth) {
            return if ctor.is_some() {
                self.stylize(&format!("[{name}]"), "special")
            } else {
                self.stylize(name, "special")
            };
        }

        self.seen.push(value.clone());
        self.current_depth = depth + 1;
        let contents = self.entries(value, &shape, depth + 1);
        self.seen.pop();
        let mut output = match contents {
            Ok(output) => output,
            Err(Error::Exception) => {
                let error = self.ctx.catch();
                if !self.is_stack_overflow(&error)? {
                    return Err(self.ctx.throw(error));
                }
                let problem = "Inspection interrupted prematurely. Maximum call stack size exceeded.";
                return self.stylize(&format!("[{name}: {problem}]"), "special");
            }
            Err(error) => return Err(error),
        };
        self.mark_circular(value, &mut shape)?;
        if self.settings.sorted.get::<Coerced<bool>>()?.0 {
            self.sort(&mut output, shape.contents.is_array(), shape.keys.len())?;
        }
        layout::render(
            self,
            output,
            &shape.base,
            &shape.open,
            &shape.close.to_string(),
            shape.contents.is_array().then_some(value),
            depth + 1,
        )
    }

    /// Number an object that one of its own properties refers to.
    fn mark_circular(&self, value: &Object<'js>, shape: &mut Shape<'js>) -> Result<()> {
        let Some(index) = self.circular.iter().position(|candidate| candidate == value) else { return Ok(()) };
        let reference = self.stylize(&format!("<ref *{}>", index + 1), "special")?;
        if self.settings.compact == Compact::True {
            shape.open = format!("{reference} {}", shape.open);
        } else if shape.base.is_empty() {
            shape.base = reference;
        } else {
            shape.base = format!("{reference} {}", shape.base);
        }
        Ok(())
    }

    fn sort(&self, output: &mut [String], is_array: bool, key_count: usize) -> Result<()> {
        let start = if is_array {
            if key_count <= 1 {
                return Ok(());
            }
            output.len() - key_count
        } else {
            0
        };
        let output = &mut output[start..];
        let entries = array(&self.ctx, output.iter().map(String::as_str))?;
        let comparator = if self.settings.sorted.as_bool() == Some(true) {
            Value::new_undefined(self.ctx.clone())
        } else {
            self.settings.sorted.clone()
        };
        call::<Value>(&entries, "sort", (comparator,))?;
        for (entry, sorted) in output.iter_mut().zip(entries.iter::<String>()) {
            *entry = sorted?;
        }
        Ok(())
    }
}

/// Built-in methods and getters that reveal the internal slots of a value.
struct Methods<'js>(Object<'js>);

js_state!(Methods);

pub(super) fn capture_intrinsics<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let intrinsics = Object::new(ctx.clone())?;
    let object: Object = Builtin::Object.get(ctx)?;
    intrinsics.set("objectKeys", object.get::<_, Function>("keys")?)?;
    intrinsics.set("dateGetTime", global_prototype(ctx, "Date")?.get::<_, Function>("getTime")?)?;
    for (name, class) in [("functionToString", "Function"), ("regexpToString", "RegExp")] {
        intrinsics.set(name, method_on(&intrinsics, class, "toString")?)?;
    }
    for (name, class, key) in [("mapEntries", "Map", "entries"), ("setValues", "Set", "values")] {
        intrinsics.set(name, method_on(&intrinsics, class, key)?)?;
    }
    for (name, class, key) in [
        ("regexpSource", "RegExp", "source"),
        ("mapSize", "Map", "size"),
        ("setSize", "Set", "size"),
        ("bufferByteLength", "ArrayBuffer", "byteLength"),
        ("sharedBufferByteLength", "SharedArrayBuffer", "byteLength"),
        ("dataViewBuffer", "DataView", "buffer"),
        ("dataViewByteLength", "DataView", "byteLength"),
        ("dataViewByteOffset", "DataView", "byteOffset"),
    ] {
        let prototype = global_prototype(ctx, class)?;
        let getter = own_named_property(&prototype, key)?
            .and_then(|property| property.getter)
            .expect("built-in accessor exists");
        intrinsics.set(name, getter)?;
    }
    let typed = prototype(ctx, &global_prototype(ctx, "Uint8Array")?)?.expect("typed arrays share a prototype");
    let tag: Symbol = Builtin::Symbol.get::<Object>(ctx)?.get("toStringTag")?;
    let getter = own_property(&typed, tag.as_value())?
        .and_then(|property| property.getter)
        .expect("typed arrays expose a toStringTag accessor");
    intrinsics.set("typedArrayTag", getter)?;
    install(ctx, Methods(intrinsics))
}
