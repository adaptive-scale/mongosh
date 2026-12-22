use std::sync::LazyLock;

use super::*;
use regex::Regex;

use crate::js::{instance_of, stack::StackBudget};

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
    call(&ctx.globals().get("Object")?, "getPrototypeOf", (object.clone(),))
}

fn global_prototype<'js>(ctx: &Ctx<'js>, name: &str) -> Result<Object<'js>> {
    ctx.globals().get::<_, Object>(name)?.get("prototype")
}

fn descriptor<'js>(obj: &Object<'js>, key: impl IntoJs<'js>) -> Result<Option<Object<'js>>> {
    call(&obj.ctx().globals().get("Object")?, "getOwnPropertyDescriptor", (obj.clone(), key))
}

fn method_on<'js>(obj: &Object<'js>, class: &str, name: &str) -> Result<Function<'js>> {
    global_prototype(obj.ctx(), class)?.get(name)
}

fn object_tag(obj: &Object<'_>) -> Result<String> {
    method_on(obj, "Object", "toString")?.call((This(obj.clone()),))
}

fn captured<'js>(obj: &Object<'js>, key: &str) -> Result<Function<'js>> {
    msh(obj.ctx()).get::<_, Object>("inspectIntrinsics")?.get(key)
}

fn brand<'js>(obj: &Object<'js>, name: &str) -> Result<Option<Value<'js>>> {
    quiet(obj.ctx(), captured(obj, name)?.call((This(obj.clone()),)))
}

fn weak_collection(obj: &Object<'_>, class: &str) -> Result<bool> {
    let candidate = Object::new(obj.ctx().clone())?;
    let result = method_on(obj, class, "has")?.call::<_, Value>((This(obj.clone()), candidate));
    Ok(quiet(obj.ctx(), result)?.is_some())
}

fn boxed<'js>(obj: &Object<'js>) -> Result<Option<(&'static str, Value<'js>)>> {
    for class in ["Number", "String", "Boolean", "BigInt", "Symbol"] {
        let value = method_on(obj, class, "valueOf")?.call((This(obj.clone()),));
        if let Some(value) = quiet(obj.ctx(), value)? {
            return Ok(Some((class, value)));
        }
    }
    Ok(None)
}

fn constructor_name(obj: &Object<'_>, state: &Inspector<'_>, depth: usize) -> Result<Option<String>> {
    let ctx = obj.ctx();
    let mut next = Some(obj.clone());
    let mut first = None;
    let mut visited = std::collections::HashSet::new();
    while let Some(current) = next {
        if !visited.insert(current.clone()) {
            break;
        }
        if let Some(property) = descriptor(&current, "constructor")? {
            let constructor: Value = property.get("value")?;
            if let Some(constructor) = constructor.as_function() {
                let name: Value = constructor.get("name")?;
                if name
                    .as_string()
                    .map(|name| name.to_string().map(|name| !name.is_empty()))
                    .transpose()?
                    .unwrap_or(true)
                    && quiet(ctx, instance_of(obj, constructor))?.unwrap_or(false)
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
        Some(name) if !tag.is_empty() && name != tag => format!("{name}{size} [{tag}] "),
        Some(name) => format!("{name}{size} "),
    }
}

fn keys<'js>(value: &Object<'js>, hidden: bool) -> Result<Vec<Value<'js>>> {
    let object: Object = value.ctx().globals().get("Object")?;
    let symbols: Array = call(&object, "getOwnPropertySymbols", (value.clone(),))?;
    let names = if hidden {
        call::<Array>(&object, "getOwnPropertyNames", (value.clone(),))?
    } else {
        match call::<Array>(&object, "keys", (value.clone(),)) {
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
    let source: String = method_on(value, "Function", "toString")?.call((This(value.clone()),))?;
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
    } else if source.starts_with("function*") {
        "GeneratorFunction"
    } else {
        "Function"
    };
    let mut base = format!("[{kind}");
    if constructor.is_none() {
        base.push_str(" (null prototype)");
    }
    match name.as_string().map(|name| name.to_string()).transpose()?.filter(|name| !name.is_empty()) {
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

fn error_base<'js>(value: &Object<'js>, indentation: usize, keys: &mut Vec<Value<'js>>) -> Result<String> {
    keys.retain(|key| !["name", "message", "stack"].iter().any(|name| equals_string(key, name)));
    if value.contains_key("cause")? && !keys.iter().any(|key| equals_string(key, "cause")) {
        keys.push("cause".into_js(value.ctx())?);
    }
    let name: Value = value.get("name")?;
    let name = if name.is_null() || name.is_undefined() { "Error".into() } else { js_text(name)? };
    let message: Value = value.get("message")?;
    let message = if message.is_null() || message.is_undefined() { String::new() } else { js_text(message)? };
    let head = if message.is_empty() { name } else { format!("{name}: {message}") };
    let frames = quiet(value.ctx(), value.get::<_, Value>("stack"))?
        .and_then(Value::into_string)
        .map(|frames| frames.to_string())
        .transpose()?
        .unwrap_or_default();
    let frames = frames.trim_end();
    let stack = if frames.starts_with(&head) {
        frames.to_owned()
    } else if frames.is_empty() {
        head
    } else {
        format!("{head}\n{frames}")
    };
    let stack = if stack.contains("\n    at") { stack } else { format!("[{stack}]") };
    Ok(text::line_indent(&stack, indentation))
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
        } else if brand(value, "setSize")?.is_some() {
            (
                Contents::Set,
                "Set".into(),
                js_text(value.get("size")?)?,
                keys(value, self.settings.show_hidden)?,
                '{',
                '}',
            )
        } else if brand(value, "mapSize")?.is_some() {
            (
                Contents::Map,
                "Map".into(),
                js_text(value.get("size")?)?,
                keys(value, self.settings.show_hidden)?,
                '{',
                '}',
            )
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
        let symbols: Object = self.ctx.globals().get("Symbol")?;
        if constructor.is_none() || value.contains_key(symbols.get::<_, Symbol>("iterator")?)? {
            if let Some(shape) = self.iterable_shape(value, constructor, tag)? {
                return Ok(shape);
            }
        }
        let mut keys = keys(value, self.settings.show_hidden)?;
        let mut base = String::new();
        let mut open = "{".to_owned();
        let mut contents = Contents::Properties;
        let function = value.is_function();
        if function {
            base = function_base(value, constructor, tag)?;
            if keys.is_empty() {
                return Ok(Display::Complete(self.stylize(&base, "special")?));
            }
        } else if constructor == Some("Object") {
            if object_tag(value)? == "[object Arguments]" {
                open = "[Arguments] {".into();
            } else if !tag.is_empty() {
                open = format!("{}{{", prefix(constructor, tag, "Object", ""));
            }
            if keys.is_empty() {
                return Ok(Display::Complete(format!("{open}}}")));
            }
        } else if value != &global_prototype(&self.ctx, "RegExp")? && brand(value, "regexpSource")?.is_some() {
            base = method_on(value, "RegExp", "toString")?.call((This(value.clone()),))?;
            let prefix = prefix(constructor, tag, "RegExp", "");
            if prefix != "RegExp " {
                base = prefix + &base;
            }
            if keys.is_empty() || self.over_depth(depth) {
                return Ok(Display::Complete(self.stylize(&base, "regexp")?));
            }
        } else if let Some(time) = brand(value, "dateGetTime")? {
            base = if time.as_number().is_some_and(f64::is_nan) {
                self.stylize("Invalid Date", "date")?
            } else {
                let date: String = method_on(value, "Date", "toISOString")?.call((This(value.clone()),))?;
                if self.settings.node_dates {
                    self.stylize(&date, "date")?
                } else {
                    format!("ISODate('{date}')")
                }
            };
            if keys.is_empty() {
                return Ok(Display::Complete(base));
            }
        } else if instance_of(value, &self.ctx.globals().get("Error")?)? || object_tag(value)? == "[object Error]" {
            base = error_base(value, self.indentation, &mut keys)?;
            if keys.is_empty() {
                return Ok(Display::Complete(base));
            }
        } else if brand(value, "bufferByteLength")?.is_some() {
            contents = Contents::ArrayBuffer;
            open = format!("{}{{", prefix(constructor, tag, "ArrayBuffer", ""));
            keys.insert(0, "byteLength".into_js(&self.ctx)?);
        } else if instance_of(value, &self.ctx.globals().get("Promise")?)? {
            contents = Contents::Promise;
            open = format!("{}{{", prefix(constructor, tag, "Promise", ""));
        } else if weak_collection(value, "WeakSet")? {
            open = format!("{}{{", prefix(constructor, tag, "WeakSet", ""));
            contents = Contents::Unknown;
        } else if weak_collection(value, "WeakMap")? {
            open = format!("{}{{", prefix(constructor, tag, "WeakMap", ""));
            contents = Contents::Unknown;
        } else if let Some((kind, primitive)) = boxed(value)? {
            base = format!("[{kind}");
            if Some(kind) != constructor {
                base.push_str(&format!(" ({})", constructor.unwrap_or("null prototype")));
            }
            base.push_str(&format!(": {}]", self.primitive(primitive, false)?));
            if !tag.is_empty() && Some(tag) != constructor {
                base.push_str(&format!(" [{tag}]"));
            }
            base = self.stylize(&base, &kind.to_lowercase())?;
            if kind == "String" {
                keys.retain(|key| array_index(key).is_none());
            }
            if keys.is_empty() {
                return Ok(Display::Complete(base));
            }
        } else {
            open = format!("{}{{", prefix(constructor, tag, "Object", ""));
            if keys.is_empty() {
                return Ok(Display::Complete(format!("{open}}}")));
            }
        }
        Ok(Display::Expand(Shape { keys, open, close: '}', base, contents }))
    }

    pub(super) fn raw(&mut self, value: &Object<'js>, depth: usize) -> Result<String> {
        let constructor = constructor_name(value, self, depth)?;
        let ctor = constructor.as_deref();
        let symbols: Object = self.ctx.globals().get("Symbol")?;
        let tag_symbol: Symbol = symbols.get("toStringTag")?;
        let tag: Value = value.get(tag_symbol.clone())?;
        let mut tag = tag.into_string().map(|tag| tag.to_string()).transpose()?.unwrap_or_default();
        if !tag.is_empty()
            && method_on(value, "Object", "propertyIsEnumerable")?.call::<_, bool>((This(value.clone()), tag_symbol))?
        {
            tag.clear();
        }
        let mut shape = match self.shape(value, ctor, &tag, depth)? {
            Display::Complete(text) => return Ok(text),
            Display::Expand(shape) => shape,
        };
        if self.over_depth(depth) {
            let name = prefix(ctor, &tag, "Object", "");
            let name = name.trim_end();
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
                let range: Object = self.ctx.globals().get("RangeError")?;
                let is_range = error.as_object().map(|obj| instance_of(obj, &range)).transpose()?.unwrap_or(false);
                let stack_error = if let Some(error) = error.as_object() {
                    js_text(error.get("message")?)?.to_ascii_lowercase().contains("stack")
                } else {
                    false
                };
                if is_range || stack_error {
                    let name = prefix(ctor, &tag, "Object", "");
                    return self.stylize(
                        &format!(
                            "[{}: Inspection interrupted prematurely. Maximum call stack size exceeded.]",
                            name.trim_end()
                        ),
                        "special",
                    );
                }
                return Err(self.ctx.throw(error));
            }
            Err(error) => return Err(error),
        };
        if let Some(index) = self.circular.iter().position(|candidate| candidate == value) {
            let reference = self.stylize(&format!("<ref *{}>", index + 1), "special")?;
            if self.settings.compact == Compact::True {
                shape.open = format!("{reference} {}", shape.open);
            } else if shape.base.is_empty() {
                shape.base = reference;
            } else {
                shape.base = format!("{reference} {}", shape.base);
            }
        }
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

    fn sort(&self, output: &mut [String], array: bool, key_count: usize) -> Result<()> {
        let start = if array {
            if key_count <= 1 {
                return Ok(());
            }
            output.len() - key_count
        } else {
            0
        };
        let output = &mut output[start..];
        let entries = Array::new(self.ctx.clone())?;
        for (index, entry) in output.iter().enumerate() {
            entries.set(index, entry.as_str())?;
        }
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

pub(super) fn capture_intrinsics<'js>(ctx: &Ctx<'js>, internals: &Object<'js>) -> Result<()> {
    let intrinsics = Object::new(ctx.clone())?;
    let object: Object = ctx.globals().get("Object")?;
    intrinsics.set("objectPrototype", object.get::<_, Object>("prototype")?)?;
    intrinsics.set("objectGetPrototypeOf", object.get::<_, Function>("getPrototypeOf")?)?;
    intrinsics.set("dateGetTime", global_prototype(ctx, "Date")?.get::<_, Function>("getTime")?)?;
    for (name, class, key) in [
        ("regexpSource", "RegExp", "source"),
        ("mapSize", "Map", "size"),
        ("setSize", "Set", "size"),
        ("bufferByteLength", "ArrayBuffer", "byteLength"),
    ] {
        let descriptor = descriptor(&global_prototype(ctx, class)?, key)?.expect("built-in accessor exists");
        intrinsics.set(name, descriptor.get::<_, Function>("get")?)?;
    }
    let typed = prototype(ctx, &global_prototype(ctx, "Uint8Array")?)?.expect("typed arrays share a prototype");
    let tag: Symbol = ctx.globals().get::<_, Object>("Symbol")?.get("toStringTag")?;
    let descriptor = descriptor(&typed, tag)?.expect("typed arrays expose a toStringTag accessor");
    intrinsics.set("typedArrayTag", descriptor.get::<_, Function>("get")?)?;
    internals.prop("inspectIntrinsics", Property::from(intrinsics))
}
