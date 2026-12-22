//! Decode driver cursor replies from borrowed BSON.

use std::collections::HashSet;

use mongodb::bson::{Document, RawBsonRef, RawDocument};
use rquickjs::{object::Property, Array, Exception, Object, Result as JsResult, Value};

use super::Conv;
use crate::{
    bson_bindings::{binary, constructor},
    js::stack::StackBudget,
};

impl<'js> Conv<'js> {
    pub(crate) fn decode_cursor_batch(&self, reply: &RawDocument) -> JsResult<Value<'js>> {
        let marker = 0;
        let _budget = StackBudget::enter(&marker);
        // Validate the entire reply before invoking JavaScript constructors.
        // Fall back to the Document decoder for duplicate keys, which keeps
        // their first position and decodes only the final value.
        if self.validate_raw_document(reply, &mut Vec::new())? {
            if let Ok(cursor) = reply.get_document("cursor") {
                // The driver consumes the command metadata. The shell's batch
                // cursor only uses the cursor subdocument.
                let result = Object::new(self.ctx.clone())?;
                result.prop(
                    "cursor",
                    Property::from(self.raw_document(cursor)?).writable().enumerable().configurable(),
                )?;
                return Ok(result.into_value());
            }
        }
        let document = Document::try_from(reply).map_err(|error| self.raw_error(error))?;
        self.document_to_js(&document)
    }

    fn validate_raw_document<'bson>(
        &self,
        document: &'bson RawDocument,
        buffers: &mut Vec<HashSet<&'bson str>>,
    ) -> JsResult<bool> {
        StackBudget::check(&self.ctx)?;
        let mut keys = buffers.pop().unwrap_or_default();
        for element in document {
            let (key, value) = element.map_err(|error| self.raw_error(error))?;
            if !keys.insert(key) || !self.validate_raw_value(value, buffers)? {
                return Ok(false);
            }
        }
        // Avoid retaining a large table from one unusually wide document.
        if keys.capacity() <= 512 {
            keys.clear();
            buffers.push(keys);
        }
        Ok(true)
    }

    fn validate_raw_value<'bson>(
        &self,
        value: RawBsonRef<'bson>,
        buffers: &mut Vec<HashSet<&'bson str>>,
    ) -> JsResult<bool> {
        match value {
            RawBsonRef::Document(doc) => self.validate_raw_document(doc, buffers),
            RawBsonRef::JavaScriptCodeWithScope(code) => self.validate_raw_document(code.scope, buffers),
            RawBsonRef::Array(items) => {
                StackBudget::check(&self.ctx)?;
                for item in items {
                    if !self.validate_raw_value(item.map_err(|error| self.raw_error(error))?, buffers)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            _ => Ok(true),
        }
    }

    fn raw_error(&self, error: impl std::fmt::Display) -> rquickjs::Error {
        Exception::throw_message(&self.ctx, &format!("invalid server reply: {error}"))
    }

    fn raw_document(&self, doc: &RawDocument) -> JsResult<Value<'js>> {
        StackBudget::check(&self.ctx)?;
        let obj = Object::new(self.ctx.clone())?;
        let mut has_ref_string = false;
        let mut has_id = false;
        let mut valid_db = true;
        let mut extra_dollar = false;
        for entry in doc {
            let (key, value) = entry.map_err(|error| self.raw_error(error))?;
            if key.starts_with('$') {
                match key {
                    "$ref" => has_ref_string = matches!(value, RawBsonRef::String(_)),
                    "$id" => has_id = !matches!(value, RawBsonRef::Null | RawBsonRef::Undefined),
                    "$db" => valid_db = matches!(value, RawBsonRef::Null | RawBsonRef::String(_)),
                    _ => extra_dollar = true,
                }
            }
            let value = self.raw_value(value)?;
            obj.prop(key, Property::from(value).writable().enumerable().configurable())?;
        }
        if has_ref_string && has_id && valid_db && !extra_dollar {
            return self.decode_db_ref(obj);
        }
        Ok(obj.into_value())
    }

    fn raw_value(&self, value: RawBsonRef<'_>) -> JsResult<Value<'js>> {
        let ctx = &self.ctx;
        Ok(match value {
            RawBsonRef::Double(v) => Value::new_float(ctx.clone(), v),
            RawBsonRef::String(s) | RawBsonRef::Symbol(s) => rquickjs::String::from_str(ctx.clone(), s)?.into_value(),
            RawBsonRef::Document(doc) => self.raw_document(doc)?,
            RawBsonRef::Array(items) => {
                StackBudget::check(ctx)?;
                let arr = Array::new(ctx.clone())?;
                for (i, item) in items.into_iter().enumerate() {
                    let item = item.map_err(|error| self.raw_error(error))?;
                    arr.set(i, self.raw_value(item)?)?;
                }
                arr.into_value()
            }
            RawBsonRef::Binary(value) => binary::from_bytes(ctx, value.subtype, value.bytes)?,
            RawBsonRef::Boolean(b) => Value::new_bool(ctx.clone(), b),
            RawBsonRef::Null => Value::new_null(ctx.clone()),
            RawBsonRef::Undefined => Value::new_undefined(ctx.clone()),
            RawBsonRef::Int32(v) => Value::new_int(ctx.clone(), v),
            RawBsonRef::JavaScriptCodeWithScope(cws) => {
                let scope = self.raw_document(cws.scope)?;
                constructor(ctx, "Code")?.construct((cws.code, scope))?
            }
            other => self.to_js(&other.try_into().map_err(|error| self.raw_error(error))?)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use mongodb::bson::{rawdoc, RawArrayBuf, RawDocumentBuf};
    use rquickjs::{Array, Object};

    use crate::{convert::Conv, engine::Engine};

    fn reply(rows: RawArrayBuf) -> RawDocumentBuf {
        rawdoc! { "ok": 1, "cursor": {"id": 0i64, "ns": "test.data", "firstBatch": rows} }
    }

    #[test]
    fn duplicate_fields_keep_their_first_position_and_last_value() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            let mut row = rawdoc! { "x": 1, "literal": {"$oid": "507f1f77bcf86cd799439011"} };
            row.append("x", 3);
            let mut rows = RawArrayBuf::new();
            rows.push(row);
            let conv = Conv::new(&ctx).unwrap();
            let decoded = conv.decode_cursor_batch(&reply(rows)).unwrap().get::<Object>().unwrap();
            let cursor: Object = decoded.get("cursor").unwrap();
            let rows: Array = cursor.get("firstBatch").unwrap();
            let row: Object = rows.get(0).unwrap();
            assert_eq!(row.keys::<String>().collect::<Result<Vec<_>, _>>().unwrap(), ["x", "literal"]);
            assert_eq!(row.get::<_, i32>("x").unwrap(), 3);
            assert!(row.get::<_, Object>("literal").unwrap().get::<_, String>("$oid").is_ok());
        });
    }

    #[test]
    fn malformed_nested_payload_fails_before_constructing_javascript_values() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            ctx.eval::<(), _>(
                r#"
                globalThis.constructed = 0;
                const actual = __msh.bson.Decimal128;
                __msh.bson.Decimal128 = new Proxy(actual, {construct(target, args) {
                    ++constructed;
                    return Reflect.construct(target, args);
                }});
                "#,
            )
            .unwrap();

            let mut rows = RawArrayBuf::new();
            rows.push(rawdoc! { "decimal": "42".parse::<mongodb::bson::Decimal128>().unwrap() });
            rows.push(rawdoc! { "inner": {"name": "invalid-value-marker"} });
            let mut raw = reply(rows).into_bytes();
            let offset = raw
                .windows(b"invalid-value-marker".len())
                .position(|window| window == b"invalid-value-marker")
                .unwrap();
            raw[offset] = 0xff;
            let raw = RawDocumentBuf::from_bytes(raw).unwrap();
            let conv = Conv::new(&ctx).unwrap();
            assert!(matches!(conv.decode_cursor_batch(&raw), Err(rquickjs::Error::Exception)));
            let error: Object = ctx.catch().get().unwrap();
            assert!(error.get::<_, String>("message").unwrap().starts_with("invalid server reply:"));
            assert_eq!(ctx.eval::<i32, _>("constructed").unwrap(), 0);
        });
    }
}
