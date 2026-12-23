//! Bidirectional JS <-> BSON value conversion.
//!
//! The rules follow what mongosh gets from the Node.js driver's BSON library
//! with its shell defaults (`promoteLongs: false`, `serializeFunctions: true`):
//!
//! * JS numbers become Int32 when they are integers in the int32 range and
//!   Double otherwise; `undefined` is stored as null.
//! * Int64 comes back as a `Long` object, Int32/Double as plain numbers.
//! * The shell's BSON wrapper classes expose a `_bsontype` tag.

use mongodb::bson::{
    oid::ObjectId,
    raw::{RawBson, RawDocumentBuf},
    spec::ElementType,
    Bson, Document,
};
use rquickjs::{
    function::Rest, object::Property, Array, Constructor, Ctx, Exception, Function, Object, Result as JsResult, Symbol,
    TypedArray, Value,
};

use crate::{
    bson_bindings::{alias, binary, buffer, constructor, long, object_id_from_bytes, timestamp},
    errors::{validate_argument, ArgumentType},
    js::{argument, nullish, property, stack::StackBudget, truthy, Builtin, Intrinsics},
};

mod encode;
mod output;
mod raw_decode;
pub(crate) use encode::prepare_query;
pub(crate) use output::array_entry_size;
pub(crate) use raw_decode::CursorReply;

// Integers in this inclusive range convert exactly to JavaScript numbers.
const EXACT_LONG_LIMIT: i64 = 1 << 53;

/// How reply values become JavaScript values.
#[derive(Clone, Copy)]
pub(crate) struct Decoding {
    /// Return result documents as BSON bytes.
    raw: bool,
    /// Return numbers and symbols as JavaScript primitives.
    promote_values: bool,
    /// Return 64-bit integers as numbers when that loses no precision.
    promote_longs: bool,
}

impl Default for Decoding {
    fn default() -> Self {
        Self { raw: false, promote_values: true, promote_longs: false }
    }
}

impl Decoding {
    pub(crate) const PROMOTED_LONGS: Self = Self { raw: false, promote_values: true, promote_longs: true };

    pub(crate) fn from_options(options: &Value<'_>) -> JsResult<Self> {
        let flag = |name, default| -> JsResult<bool> {
            let value: Value = property(options, name)?;
            if nullish(&value) {
                Ok(default)
            } else {
                truthy(&value)
            }
        };
        let defaults = Self::default();
        Ok(Self {
            raw: flag("raw", defaults.raw)?,
            promote_values: flag("promoteValues", defaults.promote_values)?,
            promote_longs: flag("promoteLongs", defaults.promote_longs)?,
        })
    }
}

/// Handles to the intrinsics captured at startup, so user code that
/// reassigns `Date` or `RegExp` cannot change how values are converted.
pub(crate) struct Conv<'js> {
    ctx: Ctx<'js>,
    date_ctor: Constructor<'js>,
    regexp_ctor: Constructor<'js>,
    server_regexp_ctor: Constructor<'js>,
    map_ctor: Object<'js>,
    map_entries: Function<'js>,
    bson_classes: Object<'js>,
    bson_version: Symbol<'js>,
    decoding: Decoding,
}

impl<'js> Conv<'js> {
    pub(crate) fn new(ctx: &Ctx<'js>) -> JsResult<Self> {
        let intrinsics = Intrinsics::get(ctx);
        Ok(Conv {
            ctx: ctx.clone(),
            date_ctor: Builtin::Date.get(ctx)?,
            regexp_ctor: Builtin::RegExp.get(ctx)?,
            server_regexp_ctor: intrinsics.server_regexp.clone(),
            map_ctor: Builtin::Map.get(ctx)?,
            map_entries: intrinsics.map_entries.clone(),
            bson_classes: crate::bson_bindings::value_classes(ctx),
            bson_version: crate::bson_bindings::version_symbol(ctx),
            decoding: Decoding::default(),
        })
    }

    pub(crate) fn with_decoding(self, decoding: Decoding) -> Self {
        Self { decoding, ..self }
    }

    /// Keep field order and repeated keys after UTF-16 names normalize to UTF-8.
    pub(crate) fn to_raw_document(&self, value: &Value<'js>) -> JsResult<RawDocumentBuf> {
        let marker = 0;
        let _budget = StackBudget::enter(&marker);
        encode::Encoder::<output::Wire>::new(self).document(value)
    }

    pub(crate) fn to_document(&self, value: &Value<'js>) -> JsResult<Document> {
        self.to_raw_document(value)?
            .to_document()
            .map_err(|error| Exception::throw_message(&self.ctx, &error.to_string()))
    }

    pub(crate) fn measure_bulk_document(&self, value: &Value<'js>) -> JsResult<usize> {
        let marker = 0;
        let _budget = StackBudget::enter(&marker);
        Ok(encode::Encoder::<output::Measure>::new(self).document(value)?.0)
    }

    pub(crate) fn to_raw_value(&self, value: &Value<'js>) -> JsResult<RawBson> {
        let marker = 0;
        let _budget = StackBudget::enter(&marker);
        Ok(encode::Encoder::<output::Wire>::new(self).value(value)?.unwrap_or(RawBson::Null))
    }

    pub(crate) fn to_bson_value(&self, value: &Value<'js>) -> JsResult<Bson> {
        self.to_raw_value(value)?
            .try_into()
            .map_err(|error: mongodb::bson::raw::Error| Exception::throw_message(&self.ctx, &error.to_string()))
    }

    // ----------------------------------------------------------------
    // BSON -> JS
    // ----------------------------------------------------------------

    pub(crate) fn document_to_js(&self, doc: &Document) -> JsResult<Value<'js>> {
        let marker = 0;
        let _budget = StackBudget::enter(&marker);
        self.decode_document(doc)
    }

    fn decode_document(&self, doc: &Document) -> JsResult<Value<'js>> {
        StackBudget::check(&self.ctx)?;
        let obj = Object::new(self.ctx.clone())?;
        let mut reference = DbRefFields::default();
        for (key, value) in doc {
            if key.starts_with('$') {
                reference.observe(key, value.element_type());
            }
            let value = self.decode_value(value)?;
            // Define an own field without invoking a setter on the prototype.
            obj.prop(key.as_str(), Property::from(value).writable().enumerable().configurable())?;
        }
        if reference.complete() {
            self.decode_db_ref(obj)
        } else {
            Ok(obj.into_value())
        }
    }

    fn decode_db_ref(&self, obj: Object<'js>) -> JsResult<Value<'js>> {
        let collection: Value = obj.get("$ref")?;
        let id: Value = obj.get("$id")?;
        let database: Value = obj.get("$db")?;
        for name in ["$ref", "$id", "$db"] {
            obj.remove(name)?;
        }
        constructor(&self.ctx, "DBRef")?.construct((collection, id, database, obj))
    }

    pub(crate) fn to_js(&self, value: &Bson) -> JsResult<Value<'js>> {
        let marker = 0;
        let _budget = StackBudget::enter(&marker);
        self.decode_value(value)
    }

    fn promotes_long(&self, value: i64) -> bool {
        self.decoding.promote_values && self.decoding.promote_longs && is_exact(value)
    }

    fn decode_value(&self, value: &Bson) -> JsResult<Value<'js>> {
        let ctx = &self.ctx;
        Ok(match value {
            // new_float keeps negative zero, which new_number would fold to 0.
            Bson::Double(v) if !self.decoding.promote_values => constructor(ctx, "Double")?.construct((*v,))?,
            Bson::Double(v) => Value::new_float(ctx.clone(), *v),
            Bson::Document(doc) if self.decoding.raw => {
                let bytes =
                    RawDocumentBuf::try_from(doc).map_err(|error| Exception::throw_message(ctx, &error.to_string()))?;
                buffer::from_bytes(ctx, bytes.as_bytes())?.into_value()
            }
            Bson::Document(doc) => self.decode_document(doc)?,
            Bson::Array(items) => {
                StackBudget::check(ctx)?;
                let arr = Array::new(ctx.clone())?;
                for (i, item) in items.iter().enumerate() {
                    arr.set(i, self.decode_value(item)?)?;
                }
                arr.into_value()
            }
            Bson::Boolean(b) => Value::new_bool(ctx.clone(), *b),
            Bson::Null => Value::new_null(ctx.clone()),
            Bson::Undefined => Value::new_undefined(ctx.clone()),
            Bson::Int32(v) if !self.decoding.promote_values => constructor(ctx, "Int32")?.construct((*v,))?,
            Bson::Int32(v) => Value::new_int(ctx.clone(), *v),
            Bson::Int64(v) if self.promotes_long(*v) => Value::new_float(ctx.clone(), *v as f64),
            Bson::Int64(v) => long::from_bson(ctx, *v)?,
            Bson::ObjectId(oid) => object_id_from_bytes(ctx, &oid.bytes())?,
            Bson::DateTime(dt) => self.date_ctor.construct((dt.timestamp_millis() as f64,))?,
            Bson::Decimal128(d) => {
                let bytes = TypedArray::<u8>::new_copy(ctx.clone(), d.bytes())?;
                constructor(ctx, "Decimal128")?.construct((bytes,))?
            }
            Bson::Timestamp(ts) => timestamp::from_bson(ctx, *ts)?,
            Bson::Binary(bin) => binary::from_bson(ctx, bin)?,
            Bson::MinKey => constructor(ctx, "MinKey")?.construct(())?,
            Bson::MaxKey => constructor(ctx, "MaxKey")?.construct(())?,
            Bson::RegularExpression(re) => {
                // BSON's legacy 's' maps to JavaScript's global flag when decoding.
                let options: String = re
                    .options
                    .chars()
                    .filter_map(|flag| match flag {
                        's' => Some('g'),
                        'i' | 'm' => Some(flag),
                        _ => None,
                    })
                    .collect();
                let mut seen = Vec::new();
                for flag in options.chars() {
                    if seen.contains(&flag) {
                        return Err(Exception::throw_syntax(
                            ctx,
                            &format!("Invalid flags supplied to RegExp constructor '{options}'"),
                        ));
                    }
                    seen.push(flag);
                }
                self.server_regexp_ctor.construct((re.pattern.as_str(), options))?
            }
            Bson::JavaScriptCode(code) => constructor(ctx, "Code")?.construct((code.as_str(),))?,
            Bson::JavaScriptCodeWithScope(cws) => {
                let scope = self.decode_document(&cws.scope)?;
                constructor(ctx, "Code")?.construct((cws.code.as_str(), scope))?
            }
            Bson::Symbol(s) if !self.decoding.promote_values => {
                constructor(ctx, "BSONSymbol")?.construct((s.as_str(),))?
            }
            Bson::String(s) | Bson::Symbol(s) => rquickjs::String::from_str(ctx.clone(), s)?.into_value(),
            Bson::DbPointer(_) => {
                // The driver type keeps its fields private; go through its
                // extended JSON form to read them.
                let ext = value.clone().into_canonical_extjson();
                let ns = ext["$dbPointer"]["$ref"].as_str().unwrap_or_default().to_string();
                let id = ext["$dbPointer"]["$id"]["$oid"].as_str().unwrap_or_default();
                let id = ObjectId::parse_str(id).map_or([0; 12], |oid| oid.bytes());
                constructor(ctx, "DBRef")?.construct((ns, object_id_from_bytes(ctx, &id)?))?
            }
        })
    }
}

fn is_exact(long: i64) -> bool {
    (-EXACT_LONG_LIMIT..=EXACT_LONG_LIMIT).contains(&long)
}

/// Measure the document or array produced by BSON serialization.
fn encoded_size(value: &Value<'_>, size_helper: bool) -> JsResult<usize> {
    use output::MeasuredValue;
    let ctx = value.ctx();
    let marker = 0;
    let _budget = StackBudget::enter(&marker);
    let conv = Conv::new(ctx)?;
    let mut encoder = if size_helper {
        encode::Encoder::<output::Measure>::for_size_helper(&conv)
    } else {
        encode::Encoder::<output::Measure>::new(&conv)
    };
    match encoder.value(value)? {
        Some(MeasuredValue::Document(size) | MeasuredValue::Array(size)) => Ok(size.0),
        _ => Err(Exception::throw_type(ctx, "expected a document (plain object)")),
    }
}

fn bsonsize<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> JsResult<f64> {
    let document = argument(&ctx, &args, 0);
    validate_argument(&document, &[ArgumentType::Object], 0, "bsonsize")?;
    encoded_size(&document, true).map(|size| size as f64)
}

pub(crate) fn register(ctx: &Ctx<'_>) -> JsResult<()> {
    ctx.globals().set("bsonsize", alias(ctx, "bsonsize", 1, None, bsonsize)?)
}

/// The field rules shared by owned command documents and borrowed batches.
#[derive(Default)]
struct DbRefFields {
    has_namespace: bool,
    has_id: bool,
    invalid_database: bool,
    other_special_field: bool,
}

impl DbRefFields {
    fn observe(&mut self, key: &str, kind: ElementType) {
        match key {
            "$ref" => self.has_namespace = kind == ElementType::String,
            "$id" => self.has_id = !matches!(kind, ElementType::Null | ElementType::Undefined),
            "$db" => self.invalid_database = kind != ElementType::String,
            _ => self.other_special_field = true,
        }
    }

    fn complete(&self) -> bool {
        self.has_namespace && self.has_id && !self.invalid_database && !self.other_special_field
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Engine;

    #[test]
    fn rejects_cycles_through_bson_wrapper_fields_but_allows_shared_references() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            let conv = Conv::new(&ctx).unwrap();
            for script in [
                "let scope = {}; const code = Code('return 1', scope); scope.code = code; ({code})",
                "let fields = {}; const ref = DBRef('items', ObjectId(), undefined, fields); fields.ref = ref; ({ref})",
            ] {
                let value = ctx.eval::<Value, _>(script).unwrap();
                assert!(matches!(conv.to_document(&value), Err(rquickjs::Error::Exception)));
                let error: Object = ctx.catch().get().unwrap();
                assert_eq!(error.get::<_, String>("message").unwrap(), "Cannot convert circular structure to BSON");
            }
            let valid = ctx.eval::<Value, _>("const shared = {n: 2}; ({a: shared, b: shared})").unwrap();
            let document = conv.to_document(&valid).unwrap();
            assert_eq!(document.get_document("a").unwrap(), document.get_document("b").unwrap());
        });
    }

    #[test]
    fn wire_encoding_keeps_each_normalized_key_in_order() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            let value: Value = ctx.eval(r#"({"\ud800x":7, "\ufffdx":8})"#).unwrap();
            let conv = Conv::new(&ctx).unwrap();
            let raw = conv.to_raw_document(&value).unwrap();
            let values: Vec<_> = raw.iter().map(|field| field.unwrap()).collect();
            use mongodb::bson::RawBsonRef;
            assert_eq!(values, [("�x", RawBsonRef::Int32(7)), ("�x", RawBsonRef::Int32(8))]);
            assert_eq!(encoded_size(&value, false).unwrap(), raw.as_bytes().len());
        });
    }

    #[test]
    fn sizing_matches_wire_encoding_and_visits_each_hook_once() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            let value: Value = ctx
                .eval(
                    r"
                globalThis.visits = [];
                ({
                    get array() {
                        visits.push('array');
                        return [undefined, -0, NumberLong('5'), Symbol('skip'), /abc/im, MaxKey(), MinKey()];
                    },
                    unicode: 'a\0🦊\ud800',
                    ['\ud800key']: 1,
                    ['\ufffdkey']: 2,
                    view: new Uint8Array(20).subarray(3, 5),
                    binary: BinData(2, 'YWJjZA=='),
                    code: Code('x', {x: 17}),
                    ref: DBRef('things', 5, 'db', {extra: 9}),
                    map: new Map([['data', Decimal128('42')]]),
                    object: {toBSON() { visits.push('hook'); return {a: [1, 2, 3]}; }}
                })
            ",
                )
                .unwrap();
            let conv = Conv::new(&ctx).unwrap();
            let measured = conv.measure_bulk_document(&value).unwrap();
            assert_eq!(ctx.eval::<String, _>("visits.join(',')").unwrap(), "array,hook");
            assert_eq!(measured, conv.to_raw_document(&value).unwrap().as_bytes().len());
            assert_eq!(ctx.eval::<String, _>("visits.join(',')").unwrap(), "array,hook,array,hook");
        });
    }

    #[test]
    fn owned_reply_decoding_uses_the_native_stack_budget() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            let mut document = Document::new();
            for _ in 0..8192 {
                document = mongodb::bson::doc! { "nested": document };
            }
            let conv = Conv::new(&ctx).unwrap();
            let result = conv.document_to_js(&document);
            // Dispose of the input iteratively so BSON's destructor does not
            // walk this deliberately deep document on the test thread's stack.
            while let Some(Bson::Document(nested)) = document.remove("nested") {
                document = nested;
            }
            assert!(matches!(result, Err(rquickjs::Error::Exception)));
            let error: Object = ctx.catch().get().unwrap();
            assert_eq!(error.get::<_, String>("name").unwrap(), "RangeError");
        });
    }

    #[test]
    fn decoded_document_fields_do_not_invoke_inherited_setters() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            ctx.eval::<(), _>(
                "Object.defineProperty(Object.prototype, 'payload', {set() { throw Error('unexpected setter'); }});",
            )
            .unwrap();
            let conv = Conv::new(&ctx).unwrap();
            let doc = mongodb::bson::doc! { "payload": 42 };
            let decoded = conv.document_to_js(&doc).unwrap();
            assert_eq!(decoded.get::<Object>().unwrap().get::<_, i32>("payload").unwrap(), 42);
        });
    }
}
