//! Encode JavaScript values with a per-document traversal path.

use std::collections::HashSet;

use mongodb::bson::{
    raw::{RawArrayBuf, RawBson, RawDocumentBuf},
    spec::BinarySubtype,
    Binary, DateTime, RawJavaScriptCodeWithScope, Regex,
};
use rquickjs::{
    function::This, Array, Atom, Error, Exception, Function, Object, Result as JsResult, String as JsString, Type,
    Value,
};

use super::Conv;
use crate::{
    bson_bindings::{
        binary,
        binary::uint8_bytes,
        bson_error, long,
        scalars::{decimal, number, object_id},
        timestamp, Kind,
    },
    js::instance_of,
};

/// Bound the native stack even for paths without a repeated object.
const MAX_DEPTH: usize = 200;

/// mongosh walks query documents before passing them to the BSON serializer.
/// Keep the original objects for encoding so a second lookup can supply a
/// different value. In particular this walk does not invoke toBSON().
pub(crate) fn prepare_query(value: &Value<'_>) -> JsResult<()> {
    fn visit<'js>(value: &Value<'js>, ancestors: &mut HashSet<Object<'js>>) -> JsResult<()> {
        let Some(object) = value.as_object().filter(|_| !value.is_function()) else { return Ok(()) };
        if ancestors.len() > MAX_DEPTH || !ancestors.insert(object.clone()) {
            return Ok(());
        }
        for value in object.values::<Value>() {
            visit(&value?, ancestors)?;
        }
        ancestors.remove(object);
        Ok(())
    }

    visit(value, &mut HashSet::new())
}

pub(super) struct Encoder<'a, 'js> {
    conv: &'a Conv<'js>,
    ancestors: HashSet<Object<'js>>,
}

impl<'a, 'js> Encoder<'a, 'js> {
    pub(super) fn new(conv: &'a Conv<'js>) -> Self {
        Self { conv, ancestors: HashSet::new() }
    }

    fn type_error<T>(&self, msg: &str) -> JsResult<T> {
        Err(Exception::throw_type(&self.conv.ctx, msg))
    }

    /// Throw a `BSONError`, the class the BSON library reports problems with.
    fn bson_error<T>(&self, msg: &str) -> JsResult<T> {
        Err(bson_error(&self.conv.ctx, msg))
    }

    // ----------------------------------------------------------------
    // JS -> BSON
    // ----------------------------------------------------------------

    pub(super) fn document(&mut self, value: &Value<'js>, depth: usize) -> JsResult<RawDocumentBuf> {
        match self.value(value, depth)? {
            Some(RawBson::Document(document)) => Ok(document),
            _ => self.type_error("expected a document (plain object)"),
        }
    }

    pub(super) fn value(&mut self, value: &Value<'js>, depth: usize) -> JsResult<Option<RawBson>> {
        if depth > MAX_DEPTH {
            return self.bson_error("Cannot convert circular structure to BSON");
        }
        let Some(object) = value.as_object() else { return self.encode_value(value, depth) };
        if !self.ancestors.insert(object.clone()) {
            return self.bson_error("Cannot convert circular structure to BSON");
        }
        let encoded = self.encode_value(value, depth);
        self.ancestors.remove(object);
        encoded
    }

    /// Returns `None` for values that are left out of documents (symbols).
    fn encode_value(&mut self, value: &Value<'js>, depth: usize) -> JsResult<Option<RawBson>> {
        Ok(Some(match value.type_of() {
            Type::Uninitialized | Type::Undefined | Type::Null => RawBson::Null,
            Type::Bool => RawBson::Boolean(value.as_bool().unwrap_or(false)),
            Type::Int => RawBson::Int32(value.as_int().unwrap_or(0)),
            Type::Float => number_to_bson(value.as_float().unwrap_or(f64::NAN)),
            Type::String => RawBson::String(bson_string(value.as_string().expect("type checked"))?),
            Type::BigInt => {
                let big = value.as_big_int().cloned().expect("type checked");
                match big.to_i64() {
                    Ok(v) => RawBson::Int64(v),
                    Err(_) => return self.bson_error("BigInt is too large to be stored as a 64-bit integer"),
                }
            }
            Type::Symbol => return Ok(None),
            Type::Array => {
                let arr = value.as_array().expect("type checked");
                let len = arr.len();
                let mut out = RawArrayBuf::new();
                for i in 0..len {
                    let item: Value = arr.get(i)?;
                    out.push(self.value(&item, depth + 1)?.unwrap_or(RawBson::Null));
                }
                RawBson::Array(out)
            }
            Type::Function | Type::Constructor => {
                // `{ a: MinKey }` passes the constructor itself; it knows how
                // to turn into a value.
                if let Some(obj) = value.as_object() {
                    let to_bson: Value = obj.get("toBSON")?;
                    if let Some(f) = to_bson.as_function() {
                        let replaced: Value = f.call((This(obj.clone()),))?;
                        return self.value(&replaced, depth + 1);
                    }
                }
                // serializeFunctions: true -- functions are stored as Code.
                let to_string: Function = self.conv.ctx.globals().get("String")?;
                let code: String = to_string.call((value.clone(),))?;
                RawBson::JavaScriptCode(code)
            }
            _ => match value.as_object() {
                Some(obj) => return self.object_to_bson(obj, depth).map(Some),
                None => RawBson::Null,
            },
        }))
    }

    fn object_to_bson(&mut self, obj: &Object<'js>, depth: usize) -> JsResult<RawBson> {
        let tag: Value = obj.get("_bsontype")?;
        if let Some(tag) = tag.as_string() {
            let tag = tag.to_string()?;
            if let Some(bson) = self.wrapper_to_bson(obj, &tag, depth)? {
                return Ok(bson);
            }
        }

        if instance_of(obj, self.conv.date_ctor.as_inner())? {
            let get_time: Function = obj.get("getTime")?;
            let ms: f64 = get_time.call((This(obj.clone()),))?;
            // An invalid Date is stored as the epoch, as the Node driver does.
            let ms = if ms.is_nan() { 0.0 } else { ms };
            return Ok(RawBson::DateTime(DateTime::from_millis(ms as i64)));
        }
        if instance_of(obj, self.conv.regexp_ctor.as_inner())?
            || instance_of(obj, self.conv.server_regexp_ctor.as_inner())?
        {
            let pattern: String = obj.get("source")?;
            let flags: String = obj.get("flags")?;
            // Same mapping the Node driver uses: `g` is stored as `s`.
            let mut options = String::new();
            if flags.contains('i') {
                options.push('i');
            }
            if flags.contains('m') {
                options.push('m');
            }
            if flags.contains('g') {
                options.push('s');
            }
            return Ok(self.regex(pattern, options)?);
        }
        if let Some(bytes) = uint8_bytes(obj) {
            return Ok(RawBson::Binary(Binary { subtype: BinarySubtype::Generic, bytes }));
        }
        let to_bson: Value = obj.get("toBSON")?;
        if let Some(f) = to_bson.as_function() {
            let replaced: Value = f.call((This(obj.clone()),))?;
            return Ok(self.value(&replaced, depth + 1)?.unwrap_or(RawBson::Null));
        }

        let mut doc = RawDocumentBuf::new();
        if instance_of(obj, &self.conv.map_ctor)? {
            let entries: Array = self.conv.map_entries.call((obj.clone(),))?;
            for i in 0..entries.len() {
                let pair: Array = entries.get(i)?;
                let key: Value = pair.get(0)?;
                let Some(key_string) = key.as_string() else {
                    if key.is_null() || key.is_undefined() {
                        let name = if key.is_null() { "null" } else { "undefined" };
                        return self.type_error(&format!("Cannot read properties of {name} (reading 'length')"));
                    }
                    return self.type_error("argument must be a string");
                };
                let key = bson_string(key_string)?;
                if key.contains('\0') {
                    return self.bson_error(&format!("key {key} must not contain null bytes"));
                }
                let value: Value = pair.get(1)?;
                if let Some(bson) = self.value(&value, depth + 1)? {
                    doc.append(key, bson);
                }
            }
            return Ok(RawBson::Document(doc));
        }
        for key in obj.keys::<Atom>() {
            let key = key?;
            // Read the original property before normalizing its name for BSON.
            let value: Value = obj.get(key.clone())?;
            if let Some(bson) = self.value(&value, depth + 1)? {
                let key = bson_string(&key.to_js_string()?)?;
                self.check_key(&key)?;
                doc.append(key, bson);
            }
        }
        Ok(RawBson::Document(doc))
    }

    fn regex(&self, pattern: String, options: String) -> JsResult<RawBson> {
        // Both components are C strings on the wire. The raw writer requires
        // callers to validate them before appending the value.
        if pattern.contains('\0') || options.contains('\0') {
            return self.bson_error("BSON regular expressions cannot contain null bytes");
        }
        Ok(RawBson::RegularExpression(Regex { pattern, options }))
    }

    fn check_key(&self, key: &str) -> JsResult<()> {
        if key.contains('\0') {
            return self.bson_error(&format!("BSON keys cannot contain null bytes, found: {key:?}"));
        }
        Ok(())
    }

    fn wrapper_to_bson(&mut self, obj: &Object<'js>, tag: &str, depth: usize) -> JsResult<Option<RawBson>> {
        let Some(kind) = Kind::from_tag(tag) else { return Ok(None) };
        Ok(Some(match kind {
            Kind::ObjectId => RawBson::ObjectId(object_id::to_bson(obj)?),
            Kind::Long => RawBson::Int64(long::to_bson(obj)?),
            Kind::Timestamp => RawBson::Timestamp(timestamp::to_bson(obj)?),
            Kind::Int32 => RawBson::Int32(number::value::<f64>(obj)? as i32),
            Kind::Double => RawBson::Double(number::value(obj)?),
            Kind::Decimal128 => RawBson::Decimal128(decimal::to_bson(obj)?),
            Kind::Binary | Kind::UUID => RawBson::Binary(binary::to_bson(obj)?),
            Kind::MinKey => RawBson::MinKey,
            Kind::MaxKey => RawBson::MaxKey,
            Kind::BSONRegExp => {
                let pattern: String = obj.get("pattern")?;
                let options: String = obj.get("options")?;
                self.regex(pattern, options)?
            }
            Kind::BSONSymbol => RawBson::Symbol(obj.get("value")?),
            Kind::Code => {
                let code: rquickjs::Coerced<String> = obj.get("code")?;
                let scope: Value = obj.get("scope")?;
                if scope.is_object() {
                    RawBson::JavaScriptCodeWithScope(RawJavaScriptCodeWithScope {
                        code: code.0,
                        scope: self.document(&scope, depth + 1)?,
                    })
                } else {
                    RawBson::JavaScriptCode(code.0)
                }
            }
            Kind::DBRef => {
                let mut doc = RawDocumentBuf::new();
                let collection: String = obj.get("collection")?;
                doc.append("$ref", collection);
                let oid: Value = obj.get("oid")?;
                doc.append("$id", self.value(&oid, depth + 1)?.unwrap_or(RawBson::Null));
                let db: Value = obj.get("db")?;
                if let Some(db) = db.as_string() {
                    doc.append("$db", db.to_string()?);
                }
                let fields: Value = obj.get("fields")?;
                if fields.is_object() {
                    for field in &self.document(&fields, depth + 1)? {
                        let (key, value) =
                            field.map_err(|error| Exception::throw_message(&self.conv.ctx, &error.to_string()))?;
                        doc.append_ref(key, value);
                    }
                }
                RawBson::Document(doc)
            }
        }))
    }
}

fn bson_string(text: &JsString<'_>) -> JsResult<String> {
    match text.to_string() {
        Err(Error::Utf8(_)) => Ok(String::from_utf16_lossy(&crate::shell_core::code_units(text.clone())?)),
        result => result,
    }
}

fn number_to_bson(v: f64) -> RawBson {
    let is_negative_zero = v == 0.0 && v.is_sign_negative();
    if !is_negative_zero && v.fract() == 0.0 && v >= i32::MIN as f64 && v <= i32::MAX as f64 {
        RawBson::Int32(v as i32)
    } else {
        RawBson::Double(v)
    }
}
