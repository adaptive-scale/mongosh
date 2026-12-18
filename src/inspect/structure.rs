use std::sync::LazyLock;

use regex::Regex;
use rquickjs::{promise::PromiseState, Constructor, TypedArray, Value};

use super::*;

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

fn is_instance<'js>(obj: &Object<'js>, constructor: &Object<'js>) -> Result<bool> {
    // JS_IsInstanceOf can report an exception from a user-defined hasInstance.
    let result =
        unsafe { rquickjs::qjs::JS_IsInstanceOf(obj.ctx().as_raw().as_ptr(), obj.as_raw(), constructor.as_raw()) };
    if result < 0 {
        Err(Error::Exception)
    } else {
        Ok(result != 0)
    }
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
                    && quiet(ctx, is_instance(obj, constructor))?.unwrap_or(false)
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
    let marker = 0;
    let exceeded_stack = state.stack_start.is_some_and(|start| start.abs_diff(stack_position(&marker)) > STACK_BUDGET);
    if state.over_depth(depth) || exceeded_stack {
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
            (Contents::Array, "Array".into(), js_text(length)?, nonindex_keys(value, self.show_hidden)?, '[', ']')
        } else if brand(value, "setSize")?.is_some() {
            (Contents::Set, "Set".into(), js_text(value.get("size")?)?, keys(value, self.show_hidden)?, '{', '}')
        } else if brand(value, "mapSize")?.is_some() {
            (Contents::Map, "Map".into(), js_text(value.get("size")?)?, keys(value, self.show_hidden)?, '{', '}')
        } else {
            let tag: Value = captured(value, "typedArrayTag")?.call((This(value.clone()),))?;
            if tag.is_undefined() {
                return Ok(None);
            }
            (
                Contents::TypedArray,
                js_text(tag)?,
                js_text(value.get("length")?)?,
                nonindex_keys(value, self.show_hidden)?,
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
        let mut keys = keys(value, self.show_hidden)?;
        let mut base = String::new();
        let mut open = "{".to_owned();
        let mut contents = Contents::Properties;
        let function = value.is_function();
        let boxed = if function { None } else { boxed(value)? };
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
                format!("ISODate('{date}')")
            };
            if keys.is_empty() {
                return Ok(Display::Complete(base));
            }
        } else if is_instance(value, &self.ctx.globals().get("Error")?)? || object_tag(value)? == "[object Error]" {
            base = error_base(value, self.indentation, &mut keys)?;
            if keys.is_empty() {
                return Ok(Display::Complete(base));
            }
        } else if brand(value, "bufferByteLength")?.is_some() {
            contents = Contents::ArrayBuffer;
            open = format!("{}{{", prefix(constructor, tag, "ArrayBuffer", ""));
            keys.insert(0, "byteLength".into_js(&self.ctx)?);
        } else if is_instance(value, &self.ctx.globals().get("Promise")?)? {
            contents = Contents::Promise;
            open = format!("{}{{", prefix(constructor, tag, "Promise", ""));
        } else if weak_collection(value, "WeakSet")? {
            open = format!("{}{{", prefix(constructor, tag, "WeakSet", ""));
            contents = Contents::Unknown;
        } else if weak_collection(value, "WeakMap")? {
            open = format!("{}{{", prefix(constructor, tag, "WeakMap", ""));
            contents = Contents::Unknown;
        } else if let Some((kind, primitive)) = boxed {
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
                let is_range = error.as_object().map(|obj| is_instance(obj, &range)).transpose()?.unwrap_or(false);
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
            if self.compact == Compact::True {
                shape.open = format!("{reference} {}", shape.open);
            } else if shape.base.is_empty() {
                shape.base = reference;
            } else {
                shape.base = format!("{reference} {}", shape.base);
            }
        }
        if self.sorted.get::<Coerced<bool>>()?.0 {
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
        let comparator = if self.sorted.as_bool() == Some(true) {
            Value::new_undefined(self.ctx.clone())
        } else {
            self.sorted.clone()
        };
        call::<Value>(&entries, "sort", (comparator,))?;
        for (entry, sorted) in output.iter_mut().zip(entries.iter::<String>()) {
            *entry = sorted?;
        }
        Ok(())
    }

    fn entries(&mut self, value: &Object<'js>, shape: &Shape<'js>, depth: usize) -> Result<Vec<String>> {
        let mut output = match shape.contents {
            Contents::Properties => Vec::new(),
            Contents::Array => self.array_entries(value, depth)?,
            Contents::TypedArray => self.typed_array(value)?,
            Contents::ArrayBuffer => self.array_buffer(value)?,
            Contents::Set | Contents::Map => self.collection_entries(value, shape.contents, depth)?,
            Contents::Promise => vec![self.promise(value, depth)?],
            Contents::Unknown => vec![self.stylize("<items unknown>", "special")?],
        };
        for key in &shape.keys {
            if shape.contents == Contents::ArrayBuffer && equals_string(key, "byteLength") {
                output.push(format!("[byteLength]: {}", self.primitive(value.get("byteLength")?, true)?));
            } else {
                output.push(self.property(value, key.clone(), depth, false, !shape.contents.is_array())?);
            }
        }
        Ok(output)
    }

    fn property(
        &mut self,
        object: &Object<'js>,
        key: Value<'js>,
        depth: usize,
        index: bool,
        object_type: bool,
    ) -> Result<String> {
        let desc = descriptor(object, key.clone())?;
        let (value, getter, setter, enumerable) = if let Some(desc) = desc {
            (
                desc.get::<_, Value>("value")?,
                desc.get::<_, Value>("get")?.into_function(),
                !desc.get::<_, Value>("set")?.is_undefined(),
                desc.get::<_, bool>("enumerable")?,
            )
        } else {
            (object.get(Atom::from_value(self.ctx.clone(), &key)?)?, None, false, true)
        };
        let mut extra = " ".to_owned();
        let formatted = if !value.is_undefined() {
            let indentation = if self.compact == Compact::True && object_type { 3 } else { 2 };
            self.indentation += indentation;
            let formatted = self.value(value, depth);
            self.indentation -= indentation;
            let formatted = formatted?;
            if indentation == 3 && self.break_length < text::width(&formatted, self.colors) as f64 {
                extra = format!("\n{}", " ".repeat(self.indentation + indentation));
            }
            formatted
        } else if let Some(getter) = getter {
            let label = if setter { "Getter/Setter" } else { "Getter" };
            if self.getters {
                let result = self.inspect_getter(object, getter, label, depth);
                match result {
                    Ok(text) => text,
                    Err(Error::Exception) => {
                        let error = self.ctx.catch();
                        let reason = match error.as_object() {
                            Some(error) => js_text(error.get("message")?)?,
                            None if !error.get::<Coerced<bool>>()?.0 => js_text(error)?,
                            None => "undefined".into(),
                        };
                        self.stylize(&format!("[{label}: <Inspection threw ({reason})>]"), "special")?
                    }
                    Err(error) => return Err(error),
                }
            } else {
                self.stylize(&format!("[{label}]"), "special")?
            }
        } else if setter {
            self.stylize("[Setter]", "special")?
        } else {
            self.stylize("undefined", "undefined")?
        };
        if index {
            return Ok(formatted);
        }
        let name = if key.is_symbol() {
            let string: Function = self.ctx.globals().get("String")?;
            self.stylize(&string.call::<_, String>((key.clone(),))?, "symbol")?
        } else {
            let key: rquickjs::String = self.ctx.globals().get::<_, Function>("String")?.call((key,))?;
            let units = code_units(key.clone())?;
            if units.iter().copied().eq("__proto__".encode_utf16()) {
                "['__proto__']".into()
            } else if !enumerable {
                format!("[{}]", String::from_utf16_lossy(&units))
            } else if identifier(&units) {
                self.stylize(&key.to_string()?, "name")?
            } else {
                self.stylize(&text::quote_units(&units), "string")?
            }
        };
        Ok(format!("{name}:{extra}{formatted}"))
    }

    fn inspect_getter(
        &mut self,
        object: &Object<'js>,
        getter: Function<'js>,
        label: &str,
        depth: usize,
    ) -> Result<String> {
        let value: Value = getter.call((This(object.clone()),))?;
        self.indentation += 2;
        let result = if value.is_null() || !value.is_object() || value.is_function() {
            self.primitive(value, true).and_then(|value| {
                Ok(format!(
                    "{} {value}{}",
                    self.stylize(&format!("[{label}:"), "special")?,
                    self.stylize("]", "special")?
                ))
            })
        } else {
            self.value(value, depth)
                .and_then(|value| Ok(format!("{} {value}", self.stylize(&format!("[{label}]"), "special")?)))
        };
        if result.is_ok() {
            self.indentation -= 2;
        }
        result
    }

    fn array_entries(&mut self, value: &Object<'js>, depth: usize) -> Result<Vec<String>> {
        let length: u32 = value.get("length")?;
        let max = limit(self.max_array_length, f64::from(length));
        let mut output = Vec::new();
        let mut index = 0u32;
        for i in 0..max.ceil() as u32 {
            let has: bool = method_on(value, "Object", "hasOwnProperty")?.call((This(value.clone()), i))?;
            if !has {
                // In sparse arrays, a run of absent elements occupies a single output entry.
                for key in value.keys::<Atom>() {
                    let key = key?.to_value()?;
                    let Some(next) = array_index(&key) else { continue };
                    if next < i {
                        continue;
                    }
                    if output.len() as f64 >= max {
                        break;
                    }
                    if index != next {
                        output.push(self.empty_items(next - index)?);
                        index = next;
                        if output.len() as f64 >= max {
                            break;
                        }
                    }
                    output.push(self.property(value, key, depth, true, false)?);
                    index += 1;
                }
                if length > index {
                    if (output.len() as f64) < max {
                        output.push(self.empty_items(length - index)?);
                    } else {
                        output.push(text::remaining(f64::from(length - index), "item"));
                    }
                }
                return Ok(output);
            }
            output.push(self.property(value, i.into_js(&self.ctx)?, depth, true, false)?);
            index += 1;
        }
        if f64::from(length) > max {
            output.push(text::remaining(f64::from(length) - max, "item"));
        }
        Ok(output)
    }

    fn empty_items(&self, count: u32) -> Result<String> {
        self.stylize(&format!("<{count} empty item{}>", if count > 1 { "s" } else { "" }), "undefined")
    }

    fn typed_array(&self, value: &Object<'js>) -> Result<Vec<String>> {
        let length = number(value.get("length")?)?;
        let max = limit(self.max_array_length, length);
        if !max.is_finite() || max.fract() != 0.0 {
            return Err(Exception::throw_range(&self.ctx, "invalid array length"));
        }
        let mut output = Vec::new();
        for index in 0..max as u32 {
            output.push(self.primitive(value.get(index)?, true)?);
        }
        if length > max {
            output.push(text::remaining(length - max, "item"));
        }
        Ok(output)
    }

    fn array_buffer(&self, value: &Object<'js>) -> Result<Vec<String>> {
        let uint8: Constructor = self.ctx.globals().get("Uint8Array")?;
        let view: TypedArray<u8> = uint8.construct((value.clone(),))?;
        // No JavaScript runs while these bytes are borrowed.
        let bytes = unsafe { view.as_bytes() }.unwrap_or_default();
        let max = limit(self.max_array_length, bytes.len() as f64);
        let mut text = bytes.iter().take(max as usize).map(|byte| format!("{byte:02x}")).collect::<Vec<_>>().join(" ");
        if bytes.len() as f64 > max {
            text.push_str(&format!(" {}", text::remaining(bytes.len() as f64 - max, "byte")));
        }
        Ok(vec![format!("{}: <{text}>", self.stylize("[Uint8Contents]", "special")?)])
    }

    fn collection_entries(&mut self, value: &Object<'js>, contents: Contents, depth: usize) -> Result<Vec<String>> {
        let size = number(value.get("size")?)?;
        let max = limit(self.max_array_length, size);
        let iterator_symbol: Symbol = self.ctx.globals().get::<_, Object>("Symbol")?.get("iterator")?;
        let iterator: Object = value.get::<_, Function>(iterator_symbol)?.call((This(value.clone()),))?;
        let next: Function = iterator.get("next")?;
        let mut output = Vec::new();
        self.indentation += 2;
        let result = (|| {
            loop {
                let item: Object = next.call((This(iterator.clone()),))?;
                if flag(&item, "done")? {
                    break;
                }
                if output.len() as f64 >= max {
                    if let Some(finish) = iterator.get::<_, Value>("return")?.into_function() {
                        finish.call::<_, Value>((This(iterator),))?;
                    }
                    break;
                }
                let item: Value = item.get("value")?;
                if contents == Contents::Map {
                    let entry: Object = item.get()?;
                    let key = self.value(entry.get(0)?, depth)?;
                    let value = self.value(entry.get(1)?, depth)?;
                    output.push(format!("{key} => {value}"));
                } else {
                    output.push(self.value(item, depth)?);
                }
            }
            Ok::<_, Error>(())
        })();
        self.indentation -= 2;
        result?;
        if size > max {
            output.push(text::remaining(size - max, "item"));
        }
        Ok(output)
    }

    fn promise(&mut self, value: &Object<'js>, depth: usize) -> Result<String> {
        let Some(promise) = value.as_promise() else { return self.stylize("<pending>", "special") };
        let rejected = match promise.state() {
            PromiseState::Pending => return self.stylize("<pending>", "special"),
            PromiseState::Resolved => false,
            PromiseState::Rejected => true,
        };
        let value = match promise.result::<Value>() {
            Some(Ok(value)) => value,
            Some(Err(Error::Exception)) if rejected => self.ctx.catch(),
            Some(Err(error)) => return Err(error),
            None => unreachable!("a settled promise has a result"),
        };
        self.indentation += 2;
        let value = self.value(value, depth);
        self.indentation -= 2;
        let value = value?;
        if rejected {
            Ok(format!("{} {value}", self.stylize("<rejected>", "special")?))
        } else {
            Ok(value)
        }
    }
}

fn identifier(units: &[u16]) -> bool {
    let Some((&first, rest)) = units.split_first() else { return false };
    let letter = |unit| matches!(unit, 65..=90 | 95 | 97..=122);
    letter(first) && rest.iter().all(|&unit| letter(unit) || (48..=57).contains(&unit))
}

fn limit(limit: f64, length: f64) -> f64 {
    if limit.is_nan() || length.is_nan() {
        f64::NAN
    } else {
        limit.max(0.0).min(length)
    }
}

pub(super) fn capture_intrinsics<'js>(ctx: &Ctx<'js>, internals: &Object<'js>) -> Result<()> {
    let intrinsics = Object::new(ctx.clone())?;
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
