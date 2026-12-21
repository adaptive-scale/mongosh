//! Encode JavaScript values with a per-document traversal path.

use std::collections::HashSet;

use mongodb::bson::{
    oid::ObjectId, spec::BinarySubtype, Binary, Bson, DateTime, Decimal128, Document, JavaScriptCodeWithScope, Regex,
    Timestamp,
};
use rquickjs::{
    function::This, Array, Atom, Error, Exception, Function, Object, Result as JsResult, String as JsString, Type,
    Value,
};

use super::Conv;
use crate::{bson_bindings::bson_error, js::instance_of};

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

    pub(super) fn document(&mut self, value: &Value<'js>, depth: usize) -> JsResult<Document> {
        match self.value(value, depth)? {
            Some(Bson::Document(document)) => Ok(document),
            _ => self.type_error("expected a document (plain object)"),
        }
    }

    pub(super) fn value(&mut self, value: &Value<'js>, depth: usize) -> JsResult<Option<Bson>> {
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
    fn encode_value(&mut self, value: &Value<'js>, depth: usize) -> JsResult<Option<Bson>> {
        Ok(Some(match value.type_of() {
            Type::Uninitialized | Type::Undefined | Type::Null => Bson::Null,
            Type::Bool => Bson::Boolean(value.as_bool().unwrap_or(false)),
            Type::Int => Bson::Int32(value.as_int().unwrap_or(0)),
            Type::Float => number_to_bson(value.as_float().unwrap_or(f64::NAN)),
            Type::String => Bson::String(bson_string(value.as_string().expect("type checked"))?),
            Type::BigInt => {
                let big = value.as_big_int().cloned().expect("type checked");
                match big.to_i64() {
                    Ok(v) => Bson::Int64(v),
                    Err(_) => return self.bson_error("BigInt is too large to be stored as a 64-bit integer"),
                }
            }
            Type::Symbol => return Ok(None),
            Type::Array => {
                let arr = value.as_array().expect("type checked");
                let len = arr.len();
                let mut out = Vec::with_capacity(len);
                for i in 0..len {
                    let item: Value = arr.get(i)?;
                    out.push(self.value(&item, depth + 1)?.unwrap_or(Bson::Null));
                }
                Bson::Array(out)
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
                Bson::JavaScriptCode(code)
            }
            _ => match value.as_object() {
                Some(obj) => return self.object_to_bson(obj, depth).map(Some),
                None => Bson::Null,
            },
        }))
    }

    fn object_to_bson(&mut self, obj: &Object<'js>, depth: usize) -> JsResult<Bson> {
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
            return Ok(Bson::DateTime(DateTime::from_millis(ms as i64)));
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
            return Ok(Bson::RegularExpression(Regex { pattern, options }));
        }
        if let Some(bytes) = uint8_bytes(obj) {
            return Ok(Bson::Binary(Binary { subtype: BinarySubtype::Generic, bytes }));
        }
        let to_bson: Value = obj.get("toBSON")?;
        if let Some(f) = to_bson.as_function() {
            let replaced: Value = f.call((This(obj.clone()),))?;
            return Ok(self.value(&replaced, depth + 1)?.unwrap_or(Bson::Null));
        }

        let mut doc = Document::new();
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
                    doc.insert(key, bson);
                }
            }
            return Ok(Bson::Document(doc));
        }
        for key in obj.keys::<Atom>() {
            let key = key?;
            // Read the original property before normalizing its name for BSON.
            let value: Value = obj.get(key.clone())?;
            if let Some(bson) = self.value(&value, depth + 1)? {
                let key = bson_string(&key.to_js_string()?)?;
                self.check_key(&key)?;
                doc.insert(key, bson);
            }
        }
        Ok(Bson::Document(doc))
    }

    fn check_key(&self, key: &str) -> JsResult<()> {
        if key.contains('\0') {
            return self.bson_error(&format!("BSON keys cannot contain null bytes, found: {key:?}"));
        }
        Ok(())
    }

    fn wrapper_to_bson(&mut self, obj: &Object<'js>, tag: &str, depth: usize) -> JsResult<Option<Bson>> {
        Ok(Some(match tag {
            "ObjectId" | "ObjectID" => {
                let buffer: Object = obj.get("buffer")?;
                match uint8_bytes(&buffer).and_then(|b| <[u8; 12]>::try_from(b).ok()) {
                    Some(raw) => Bson::ObjectId(ObjectId::from_bytes(raw)),
                    None => return self.bson_error("invalid ObjectId"),
                }
            }
            "Long" => {
                let low: i32 = obj.get("low")?;
                let high: i32 = obj.get("high")?;
                Bson::Int64(((high as i64) << 32) | (low as u32 as i64))
            }
            "Timestamp" => {
                let low: i32 = obj.get("low")?;
                let high: i32 = obj.get("high")?;
                Bson::Timestamp(Timestamp { time: high as u32, increment: low as u32 })
            }
            "Int32" => {
                let v: f64 = obj.get("value")?;
                Bson::Int32(v as i32)
            }
            "Double" => {
                let v: f64 = obj.get("value")?;
                Bson::Double(v)
            }
            "Decimal128" => {
                let bytes: Object = obj.get("bytes")?;
                match uint8_bytes(&bytes).and_then(|b| <[u8; 16]>::try_from(b).ok()) {
                    Some(raw) => Bson::Decimal128(Decimal128::from_bytes(raw)),
                    None => return self.bson_error("invalid Decimal128"),
                }
            }
            "Binary" | "UUID" => {
                let buffer: Object = obj.get("buffer")?;
                let subtype: i32 = obj.get("sub_type")?;
                let position: Value = obj.get("position")?;
                let mut bytes = uint8_bytes(&buffer).unwrap_or_default();
                if let Some(pos) = position.as_number() {
                    bytes.truncate(pos.max(0.0) as usize);
                }
                Bson::Binary(Binary { subtype: BinarySubtype::from(subtype as u8), bytes })
            }
            "MinKey" => Bson::MinKey,
            "MaxKey" => Bson::MaxKey,
            "BSONRegExp" => {
                let pattern: String = obj.get("pattern")?;
                let options: String = obj.get("options")?;
                Bson::RegularExpression(Regex { pattern, options })
            }
            "BSONSymbol" => Bson::Symbol(obj.get("value")?),
            "Code" => {
                let code: rquickjs::Coerced<String> = obj.get("code")?;
                let scope: Value = obj.get("scope")?;
                if scope.is_object() {
                    Bson::JavaScriptCodeWithScope(JavaScriptCodeWithScope {
                        code: code.0,
                        scope: self.document(&scope, depth + 1)?,
                    })
                } else {
                    Bson::JavaScriptCode(code.0)
                }
            }
            "DBRef" => {
                let mut doc = Document::new();
                let collection: String = obj.get("collection")?;
                doc.insert("$ref", collection);
                let oid: Value = obj.get("oid")?;
                doc.insert("$id", self.value(&oid, depth + 1)?.unwrap_or(Bson::Null));
                let db: Value = obj.get("db")?;
                if let Some(db) = db.as_string() {
                    doc.insert("$db", db.to_string()?);
                }
                let fields: Value = obj.get("fields")?;
                if fields.is_object() {
                    for (k, v) in self.document(&fields, depth + 1)? {
                        doc.insert(k, v);
                    }
                }
                Bson::Document(doc)
            }
            _ => return Ok(None),
        }))
    }
}

fn bson_string(text: &JsString<'_>) -> JsResult<String> {
    match text.to_string() {
        Err(Error::Utf8(_)) => Ok(String::from_utf16_lossy(&crate::shell_core::code_units(text.clone())?)),
        result => result,
    }
}

fn number_to_bson(v: f64) -> Bson {
    let is_negative_zero = v == 0.0 && v.is_sign_negative();
    if !is_negative_zero && v.fract() == 0.0 && v >= i32::MIN as f64 && v <= i32::MAX as f64 {
        Bson::Int32(v as i32)
    } else {
        Bson::Double(v)
    }
}

/// The bytes of a `Uint8Array`, or `None` when the object is something else.
fn uint8_bytes(obj: &Object<'_>) -> Option<Vec<u8>> {
    let arr = obj.as_typed_array::<u8>()?;
    // SAFETY: the bytes are copied out before any JS can run and detach or
    // resize the underlying buffer.
    Some(unsafe { arr.as_bytes() }.map(|b| b.to_vec()).unwrap_or_default())
}
