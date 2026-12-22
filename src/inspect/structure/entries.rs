//! Render array items, own properties, and values held by built-in objects.

use rquickjs::{
    function::This, promise::PromiseState, qjs, Atom, Coerced, Constructor, Error, Exception, Function, IntoJs, Object,
    Result, TypedArray, Value,
};

use super::{array_index, captured, method_on, Contents, Shape};
use crate::{
    inspect::{flag, js_text, number, text, Compact, Inspector},
    shell_core::with_code_units,
};

struct OwnProperty<'js> {
    value: Value<'js>,
    getter: Option<Function<'js>>,
    setter: bool,
    enumerable: bool,
}

fn own_property<'js>(object: &Object<'js>, key: &Value<'js>) -> Result<Option<OwnProperty<'js>>> {
    let ctx = object.ctx();
    let mut buffer = std::mem::MaybeUninit::uninit();
    let raw = ctx.as_raw().as_ptr();
    // Read the descriptor directly so formatting data properties does not
    // allocate a JavaScript descriptor object or invoke an accessor.
    unsafe {
        let atom = qjs::JS_ValueToAtom(raw, key.as_raw());
        if atom == qjs::JS_ATOM_NULL {
            return Err(Error::Exception);
        }
        let status = qjs::JS_GetOwnProperty(raw, buffer.as_mut_ptr(), object.as_raw(), atom);
        qjs::JS_FreeAtom(raw, atom);
        if status < 0 {
            return Err(Error::Exception);
        }
        if status == 0 {
            return Ok(None);
        }
        // A successful lookup initializes the descriptor and gives us ownership
        // of its three values. Wrap each in a Value so all refs are released.
        let info = buffer.assume_init();
        Ok(Some(OwnProperty {
            value: Value::from_raw(ctx.clone(), info.value),
            getter: Value::from_raw(ctx.clone(), info.getter).into_function(),
            setter: !Value::from_raw(ctx.clone(), info.setter).is_undefined(),
            enumerable: info.flags & qjs::JS_PROP_ENUMERABLE as i32 != 0,
        }))
    }
}

impl<'js> Inspector<'js> {
    pub(super) fn entries(&mut self, value: &Object<'js>, shape: &Shape<'js>, depth: usize) -> Result<Vec<String>> {
        let mut output = match shape.contents {
            Contents::Properties => Vec::new(),
            Contents::Array => self.array_entries(value, depth)?,
            Contents::TypedArray => self.typed_array(value)?,
            Contents::ArrayBuffer => self.array_buffer(value, "bufferByteLength")?,
            Contents::SharedArrayBuffer => self.array_buffer(value, "sharedBufferByteLength")?,
            Contents::DataView => self.data_view(value, depth)?,
            Contents::Set | Contents::Map => self.collection_entries(value, shape.contents, depth)?,
            Contents::Promise => vec![self.promise(value, depth)?],
            Contents::Unknown => vec![self.stylize("<items unknown>", "special")?],
        };
        for key in &shape.keys {
            output.push(self.property(value, key.clone(), depth, false, !shape.contents.is_array())?);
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
        let OwnProperty { value, getter, setter, enumerable } = match own_property(object, &key)? {
            Some(property) => property,
            None => OwnProperty {
                value: object.get(Atom::from_value(self.ctx.clone(), &key)?)?,
                getter: None,
                setter: false,
                enumerable: true,
            },
        };
        let mut extra = " ".to_owned();
        let formatted = if !value.is_undefined() {
            let indentation = if self.settings.compact == Compact::True && object_type { 3 } else { 2 };
            self.indentation += indentation;
            let formatted = self.value(value, depth);
            self.indentation -= indentation;
            let formatted = formatted?;
            if indentation == 3 && self.settings.break_length < text::width(&formatted, self.settings.colors) as f64 {
                extra = format!("\n{}", " ".repeat(self.indentation + indentation));
            }
            formatted
        } else if let Some(getter) = getter {
            let label = if setter { "Getter/Setter" } else { "Getter" };
            if self.settings.getters {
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
            let key = match key.as_string() {
                Some(key) => key.clone(),
                None => self.ctx.globals().get::<_, Function>("String")?.call((key,))?,
            };
            match key.to_string() {
                Ok(name) if name == "__proto__" => "['__proto__']".into(),
                Ok(name) if !enumerable => format!("[{name}]"),
                Ok(name) if identifier(&name) => self.stylize(&name, "name")?,
                _ if !enumerable => format!("[{}]", with_code_units(&key, String::from_utf16_lossy)?),
                _ => self.stylize(&text::quote(key)?, "string")?,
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
        let max = limit(self.limits().array_length, f64::from(length));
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
        let max = limit(self.limits().array_length, length);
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

    fn array_buffer(&self, value: &Object<'js>, length_getter: &str) -> Result<Vec<String>> {
        let length: Value = captured(value, length_getter)?.call((This(value.clone()),))?;
        let uint8: Constructor = self.ctx.globals().get("Uint8Array")?;
        let view: TypedArray<u8> = uint8.construct((value.clone(),))?;
        // No JavaScript runs while these bytes are borrowed.
        let bytes = unsafe { view.as_bytes() }.unwrap_or_default();
        let max = limit(self.limits().array_length, bytes.len() as f64);
        let mut text = bytes.iter().take(max as usize).map(|byte| format!("{byte:02x}")).collect::<Vec<_>>().join(" ");
        if bytes.len() as f64 > max {
            text.push_str(&format!(" {}", text::remaining(bytes.len() as f64 - max, "byte")));
        }
        Ok(vec![
            format!("{}: <{text}>", self.stylize("[Uint8Contents]", "special")?),
            format!("[byteLength]: {}", self.primitive(length, true)?),
        ])
    }

    fn data_view(&mut self, value: &Object<'js>, depth: usize) -> Result<Vec<String>> {
        let mut entries = Vec::new();
        for (key, getter) in
            [("byteLength", "dataViewByteLength"), ("byteOffset", "dataViewByteOffset"), ("buffer", "dataViewBuffer")]
        {
            let field = captured(value, getter)?.call((This(value.clone()),))?;
            self.indentation += 2;
            let rendered = self.value(field, depth);
            self.indentation -= 2;
            entries.push(format!("[{key}]: {}", rendered?));
        }
        Ok(entries)
    }

    fn collection_entries(&mut self, value: &Object<'js>, contents: Contents, depth: usize) -> Result<Vec<String>> {
        let (size, items) =
            if contents == Contents::Map { ("mapSize", "mapEntries") } else { ("setSize", "setValues") };
        let size = number(captured(value, size)?.call((This(value.clone()),))?)?;
        let max = limit(self.limits().array_length, size);
        let iterator: Object = captured(value, items)?.call((This(value.clone()),))?;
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

fn identifier(name: &str) -> bool {
    let Some((&first, rest)) = name.as_bytes().split_first() else { return false };
    let letter = |byte: u8| byte.is_ascii_alphabetic() || byte == b'_';
    letter(first) && rest.iter().all(|&byte| letter(byte) || byte.is_ascii_digit())
}

fn limit(limit: f64, length: f64) -> f64 {
    if limit.is_nan() || length.is_nan() {
        f64::NAN
    } else {
        limit.max(0.0).min(length)
    }
}
