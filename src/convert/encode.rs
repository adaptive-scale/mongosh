//! Encode JavaScript values with a per-document traversal path.

use std::{collections::HashSet, marker::PhantomData};

use mongodb::bson::{raw::RawBson, DateTime, Regex};
use rquickjs::{function::This, Array, Atom, Exception, Function, Object, Result as JsResult, Type, Value};

use super::{
    output::{bson_string, Output},
    Conv,
};
use crate::{
    bson_bindings::{
        binary, bson_error, bson_version_error, long,
        scalars::{decimal, number, object_id},
        timestamp, Kind, BSON_MAJOR_VERSION,
    },
    js::{instance_of, stack::StackBudget, Intrinsics},
};

/// mongosh walks query documents before passing them to the BSON serializer.
/// Keep the original objects for encoding so a second lookup can supply a
/// different value. In particular this walk does not invoke toBSON().
pub(crate) fn prepare_query(value: &Value<'_>) -> JsResult<()> {
    fn visit<'js>(value: &Value<'js>, ancestors: &mut HashSet<Object<'js>>) -> JsResult<()> {
        let Some(object) = value.as_object().filter(|_| !value.is_function()) else { return Ok(()) };
        if StackBudget::exceeded() || !ancestors.insert(object.clone()) {
            return Ok(());
        }
        for value in object.values::<Value>() {
            visit(&value?, ancestors)?;
        }
        ancestors.remove(object);
        Ok(())
    }

    let marker = 0;
    let _budget = StackBudget::enter(&marker);
    visit(value, &mut HashSet::new())
}

pub(super) struct Encoder<'a, 'js, O> {
    conv: &'a Conv<'js>,
    ancestors: HashSet<Object<'js>>,
    size_helper: bool,
    output: PhantomData<O>,
}

impl<'a, 'js, O: Output> Encoder<'a, 'js, O> {
    pub(super) fn new(conv: &'a Conv<'js>) -> Self {
        Self { conv, ancestors: HashSet::new(), size_helper: false, output: PhantomData }
    }

    pub(super) fn for_size_helper(conv: &'a Conv<'js>) -> Self {
        Self { size_helper: true, ..Self::new(conv) }
    }

    fn type_error<T>(&self, msg: &str) -> JsResult<T> {
        Err(Exception::throw_type(&self.conv.ctx, msg))
    }

    /// Throw a `BSONError`, the class the BSON library reports problems with.
    fn bson_error<T>(&self, msg: &str) -> JsResult<T> {
        Err(bson_error(&self.conv.ctx, msg))
    }

    pub(super) fn document(&mut self, value: &Value<'js>) -> JsResult<O::Document> {
        self.value(value)?
            .and_then(O::into_document)
            .ok_or_else(|| Exception::throw_type(&self.conv.ctx, "expected a document (plain object)"))
    }

    pub(super) fn value(&mut self, value: &Value<'js>) -> JsResult<Option<O::Value>> {
        StackBudget::check(&self.conv.ctx)?;
        let Some(object) = value.as_object() else { return self.encode_value(value) };
        if !self.ancestors.insert(object.clone()) {
            return self.bson_error("Cannot convert circular structure to BSON");
        }
        let encoded = self.encode_value(value);
        self.ancestors.remove(object);
        encoded
    }

    /// Returns `None` for values that are left out of documents.
    fn encode_value(&mut self, value: &Value<'js>) -> JsResult<Option<O::Value>> {
        let raw = match value.type_of() {
            Type::Uninitialized | Type::Undefined if self.size_helper => return Ok(None),
            Type::Uninitialized | Type::Undefined | Type::Null => RawBson::Null,
            Type::Bool => RawBson::Boolean(value.as_bool().unwrap_or(false)),
            Type::Int => RawBson::Int32(value.as_int().unwrap_or(0)),
            Type::Float => number_to_bson(value.as_float().unwrap_or(f64::NAN)),
            Type::String => return O::string(value.as_string().expect("type checked")).map(Some),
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
                let mut out = O::Array::default();
                let mut written = 0;
                for i in 0..len {
                    let item: Value = arr.get(i)?;
                    let encoded = if item.is_undefined() { Some(O::scalar(RawBson::Null)) } else { self.value(&item)? };
                    if let Some(encoded) = encoded {
                        O::push(&mut out, written, encoded);
                        written += 1;
                    }
                }
                return Ok(Some(O::array(out)));
            }
            Type::Function | Type::Constructor => {
                if self.size_helper {
                    return Ok(None);
                }
                // `{ a: MinKey }` passes the constructor itself; it knows how
                // to turn into a value.
                if let Some(obj) = value.as_object() {
                    let to_bson: Value = obj.get("toBSON")?;
                    if let Some(f) = to_bson.as_function() {
                        let replaced: Value = f.call((This(obj.clone()),))?;
                        return self.value(&replaced);
                    }
                }
                // serializeFunctions: true -- functions are stored as Code.
                let to_string: Function = self.conv.ctx.globals().get("String")?;
                let code: String = to_string.call((value.clone(),))?;
                RawBson::JavaScriptCode(code)
            }
            _ => match value.as_object() {
                Some(obj) => return self.object_to_bson(obj).map(Some),
                None => RawBson::Null,
            },
        };
        Ok(Some(O::scalar(raw)))
    }

    fn object_to_bson(&mut self, obj: &Object<'js>) -> JsResult<O::Value> {
        if instance_of(obj, self.conv.date_ctor.as_inner())? {
            let get_time: Function = obj.get("getTime")?;
            let ms: f64 = get_time.call((This(obj.clone()),))?;
            // An invalid Date is stored as the epoch, as the Node driver does.
            let ms = if ms.is_nan() { 0.0 } else { ms };
            return Ok(O::scalar(RawBson::DateTime(DateTime::from_millis(ms as i64))));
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
            return self.regex(pattern, options).map(O::scalar);
        }
        if let Some(binary) = O::uint8(obj) {
            return Ok(binary);
        }
        let to_bson: Value = obj.get("toBSON")?;
        if let Some(f) = to_bson.as_function() {
            if self.has_bson_hook(obj)? {
                let replaced: Value = f.call((This(obj.clone()),))?;
                return Ok(self.value(&replaced)?.unwrap_or_else(|| O::scalar(RawBson::Null)));
            }
        }
        let tag: Value = obj.get("_bsontype")?;
        if !self.size_helper && !crate::js::nullish(&tag) {
            let version: Value = obj.get(self.conv.bson_version.clone())?;
            if version.as_number() != Some(f64::from(BSON_MAJOR_VERSION)) {
                return Err(bson_version_error(&self.conv.ctx));
            }
            let text = tag.get::<rquickjs::Coerced<String>>()?.0;
            let invalid = || bson_error(&self.conv.ctx, format!("Unrecognized or invalid _bsontype: {text}"));
            let kind = Kind::from_tag(&text).ok_or_else(&invalid)?;
            let constructor: Object = self.conv.bson_classes.get(kind.name())?;
            if !instance_of(obj, &constructor)? {
                return Err(invalid());
            }
            return self.wrapper_to_bson(obj, kind);
        }
        if let Some(tag) = tag.as_string() {
            if let Some(kind) = Kind::from_tag(&tag.to_string()?) {
                return self.wrapper_to_bson(obj, kind);
            }
        }

        let mut doc = O::Document::default();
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
                super::output::check_key(&self.conv.ctx, &key)?;
                let value: Value = pair.get(1)?;
                if let Some(bson) = self.value(&value)? {
                    O::append(&mut doc, &key, bson);
                }
            }
            return Ok(O::document(doc));
        }
        for key in obj.keys::<Atom>() {
            let key = key?;
            // Read the original property before normalizing its name for BSON.
            let value: Value = obj.get(key.clone())?;
            if let Some(bson) = self.value(&value)? {
                O::append_property(&mut doc, &key.to_js_string()?, bson)?;
            }
        }
        Ok(O::document(doc))
    }

    fn has_bson_hook(&self, object: &Object<'js>) -> JsResult<bool> {
        let intrinsics = Intrinsics::get(&self.conv.ctx)?;
        let base = intrinsics.object_prototype()?;
        let mut current = Some(object.clone());
        let mut visited = HashSet::new();
        while let Some(object) = current {
            if object == base || !visited.insert(object.clone()) {
                return Ok(false);
            }
            if intrinsics.has_own_property(object.clone(), "toBSON")? {
                return Ok(true);
            }
            current = intrinsics.prototype_of(object)?;
        }
        Ok(false)
    }

    fn regex(&self, pattern: String, options: String) -> JsResult<RawBson> {
        // Both components are C strings on the wire. The raw writer requires
        // callers to validate them before appending the value.
        if pattern.contains('\0') || options.contains('\0') {
            return self.bson_error("BSON regular expressions cannot contain null bytes");
        }
        Ok(RawBson::RegularExpression(Regex { pattern, options }))
    }

    fn wrapper_to_bson(&mut self, obj: &Object<'js>, kind: Kind) -> JsResult<O::Value> {
        let raw = match kind {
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
                    return Ok(O::scope(code.0, self.document(&scope)?));
                } else {
                    RawBson::JavaScriptCode(code.0)
                }
            }
            Kind::DBRef => {
                let mut doc = O::Document::default();
                let collection: String = obj.get("collection")?;
                O::append(&mut doc, "$ref", O::scalar(RawBson::String(collection)));
                let oid: Value = obj.get("oid")?;
                O::append(&mut doc, "$id", self.value(&oid)?.unwrap_or_else(|| O::scalar(RawBson::Null)));
                let db: Value = obj.get("db")?;
                if let Some(db) = db.as_string() {
                    O::append(&mut doc, "$db", O::scalar(RawBson::String(db.to_string()?)));
                }
                let fields: Value = obj.get("fields")?;
                if fields.is_object() {
                    O::append_fields(&mut doc, self.document(&fields)?)
                        .map_err(|error| Exception::throw_message(&self.conv.ctx, &error.to_string()))?;
                }
                return Ok(O::document(doc));
            }
        };
        Ok(O::scalar(raw))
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
