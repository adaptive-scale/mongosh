//! Validate and decode cursor replies directly from borrowed BSON.

use std::collections::{HashMap, HashSet};

use mongodb::bson::{raw, RawBsonRef, RawDocument};
use rquickjs::{object::Property, Array, Exception, Object, Result as JsResult, Value};

use super::{is_exact, Conv, DbRefFields};
use crate::{
    bson_bindings::{binary, buffer, constructor},
    js::stack::StackBudget,
};

#[derive(Clone, Copy)]
pub(crate) enum CursorReply {
    Documents,
    FullCommand,
    ChangeStream,
}

/// The results in a cursor batch.
#[derive(Clone, Copy)]
enum Rows {
    Documents,
    /// Change events return exact 64-bit integers as numbers.
    Events,
}

/// The part of a reply that a value belongs to.
#[derive(Clone, Copy)]
enum Content {
    Ordinary,
    Reply(Rows),
    Cursor(Rows),
    Row(Rows),
}

impl Content {
    fn field(self, key: &str, value: RawBsonRef<'_>) -> Self {
        match (self, key, value) {
            (Self::Reply(rows), "cursor", RawBsonRef::Document(_)) => Self::Cursor(rows),
            (Self::Cursor(rows), "firstBatch" | "nextBatch", RawBsonRef::Array(_)) => Self::Row(rows),
            (Self::Row(Rows::Events), _, _) => self,
            _ => Self::Ordinary,
        }
    }
}

impl<'js> Conv<'js> {
    pub(crate) fn decode_cursor_reply(&self, reply: &RawDocument, kind: CursorReply) -> JsResult<Value<'js>> {
        let marker = 0;
        let _budget = StackBudget::enter(&marker);
        // Validate even fields that a later duplicate overwrites before
        // invoking any JavaScript constructors.
        let unique = self.validate_raw_document(reply, &mut Vec::new())?;
        if unique && matches!(kind, CursorReply::Documents) {
            if let Ok(cursor) = reply.get_document("cursor") {
                // Ordinary batch consumers use only the cursor subdocument.
                let result = Object::new(self.ctx.clone())?;
                result.prop(
                    "cursor",
                    Property::from(self.raw_document(cursor, true, Content::Cursor(Rows::Documents))?)
                        .writable()
                        .enumerable()
                        .configurable(),
                )?;
                return Ok(result.into_value());
            }
        }
        let content = match kind {
            CursorReply::ChangeStream => Content::Reply(Rows::Events),
            CursorReply::Documents => Content::Reply(Rows::Documents),
            CursorReply::FullCommand => Content::Ordinary,
        };
        self.raw_document(reply, unique, content)
    }

    fn validate_raw_document<'bson>(
        &self,
        document: &'bson RawDocument,
        buffers: &mut Vec<HashSet<&'bson str>>,
    ) -> JsResult<bool> {
        StackBudget::check(&self.ctx)?;
        let mut keys = buffers.pop().unwrap_or_default();
        let mut unique = true;
        for element in document {
            let (key, value) = element.map_err(|error| self.raw_error(error))?;
            unique &= keys.insert(key);
            unique &= self.validate_raw_value(value, buffers)?;
        }
        // Avoid retaining a large table from one unusually wide document.
        if keys.capacity() <= 512 {
            keys.clear();
            buffers.push(keys);
        }
        Ok(unique)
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
                let mut unique = true;
                for item in items {
                    unique &= self.validate_raw_value(item.map_err(|error| self.raw_error(error))?, buffers)?;
                }
                Ok(unique)
            }
            _ => Ok(true),
        }
    }

    fn raw_error(&self, error: impl std::fmt::Display) -> rquickjs::Error {
        Exception::throw_message(&self.ctx, &format!("invalid server reply: {error}"))
    }

    fn raw_document(&self, doc: &RawDocument, unique: bool, content: Content) -> JsResult<Value<'js>> {
        StackBudget::check(&self.ctx)?;
        if unique {
            return self.raw_fields(doc.iter(), unique, content);
        }

        // Match Document's first-position/last-value semantics without
        // creating an owned BSON tree or converting overwritten values to JS.
        let mut fields = Vec::new();
        let mut positions = HashMap::new();
        for entry in doc {
            let (key, value) = entry.map_err(|error| self.raw_error(error))?;
            let position = *positions.entry(key).or_insert(fields.len());
            if position == fields.len() {
                fields.push((key, value));
            } else {
                fields[position] = (key, value);
            }
        }
        self.raw_fields(fields.into_iter().map(Ok), unique, content)
    }

    fn raw_fields<'bson>(
        &self,
        fields: impl Iterator<Item = raw::Result<(&'bson str, RawBsonRef<'bson>)>>,
        unique: bool,
        content: Content,
    ) -> JsResult<Value<'js>> {
        let obj = Object::new(self.ctx.clone())?;
        let mut reference = DbRefFields::default();
        for entry in fields {
            let (key, value) = entry.map_err(|error| self.raw_error(error))?;
            if key.starts_with('$') {
                reference.observe(key, value.element_type());
            }
            let value = self.raw_value(value, unique, content.field(key, value))?;
            obj.prop(key, Property::from(value).writable().enumerable().configurable())?;
        }
        if reference.complete() {
            self.decode_db_ref(obj)
        } else {
            Ok(obj.into_value())
        }
    }

    fn raw_value(&self, value: RawBsonRef<'_>, unique: bool, content: Content) -> JsResult<Value<'js>> {
        let ctx = &self.ctx;
        Ok(match value {
            RawBsonRef::Double(v) if self.decoding.promote_values => Value::new_float(ctx.clone(), v),
            RawBsonRef::String(s) => rquickjs::String::from_str(ctx.clone(), s)?.into_value(),
            RawBsonRef::Document(doc) if self.decoding.raw && matches!(content, Content::Row(_)) => {
                buffer::from_bytes(ctx, doc.as_bytes())?.into_value()
            }
            RawBsonRef::Document(doc) => self.raw_document(doc, unique, content)?,
            RawBsonRef::Array(items) => {
                StackBudget::check(ctx)?;
                let arr = Array::new(ctx.clone())?;
                for (i, item) in items.into_iter().enumerate() {
                    let item = item.map_err(|error| self.raw_error(error))?;
                    arr.set(i, self.raw_value(item, unique, content)?)?;
                }
                arr.into_value()
            }
            RawBsonRef::Binary(value) => binary::from_bytes(ctx, value.subtype, value.bytes)?,
            RawBsonRef::Boolean(b) => Value::new_bool(ctx.clone(), b),
            RawBsonRef::Null => Value::new_null(ctx.clone()),
            RawBsonRef::Undefined => Value::new_undefined(ctx.clone()),
            RawBsonRef::Int32(v) if self.decoding.promote_values => Value::new_int(ctx.clone(), v),
            RawBsonRef::Int64(v) if matches!(content, Content::Row(Rows::Events)) && is_exact(v) => {
                Value::new_float(ctx.clone(), v as f64)
            }
            RawBsonRef::JavaScriptCodeWithScope(cws) => {
                let scope = self.raw_document(cws.scope, unique, content)?;
                constructor(ctx, "Code")?.construct((cws.code, scope))?
            }
            other => self.decode_value(&other.try_into().map_err(|error| self.raw_error(error))?)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use mongodb::bson::{rawdoc, RawArrayBuf, RawDocumentBuf};
    use rquickjs::{Array, Object};

    use super::CursorReply;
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
            let decoded =
                conv.decode_cursor_reply(&reply(rows), CursorReply::Documents).unwrap().get::<Object>().unwrap();
            let cursor: Object = decoded.get("cursor").unwrap();
            let rows: Array = cursor.get("firstBatch").unwrap();
            let row: Object = rows.get(0).unwrap();
            assert_eq!(row.keys::<String>().collect::<Result<Vec<_>, _>>().unwrap(), ["x", "literal"]);
            assert_eq!(row.get::<_, i32>("x").unwrap(), 3);
            assert!(row.get::<_, Object>("literal").unwrap().get::<_, String>("$oid").is_ok());
        });
    }

    #[test]
    fn change_streams_promote_exact_longs_only_within_events() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            let input = rawdoc! {
                "ok": 1, "nInserted": 3i64,
                "cursor": {"id": 0i64, "ns": "test.data", "nextBatch": [
                    {"exact": -(1i64 << 53), "nested": {"inexact": (1i64 << 53) + 1}}
                ]}
            };
            let conv = Conv::new(&ctx).unwrap();
            let reply: Object = conv.decode_cursor_reply(&input, CursorReply::ChangeStream).unwrap().get().unwrap();
            let count: rquickjs::Value = reply.get("nInserted").unwrap();
            assert!(count.is_object());
            let cursor: Object = reply.get("cursor").unwrap();
            let id: rquickjs::Value = cursor.get("id").unwrap();
            assert!(id.is_object());
            let events: Array = cursor.get("nextBatch").unwrap();
            let event: Object = events.get(0).unwrap();
            assert_eq!(event.get::<_, f64>("exact").unwrap(), -(1i64 << 53) as f64);
            let nested: Object = event.get("nested").unwrap();
            let inexact: rquickjs::Value = nested.get("inexact").unwrap();
            assert!(inexact.is_object());
        });
    }

    #[test]
    fn malformed_nested_payload_fails_before_constructing_javascript_values() {
        let engine = Engine::new().unwrap();
        engine.expose_internals();
        engine.context().with(|ctx| {
            ctx.eval::<(), _>(
                r#"
                globalThis.constructed = 0;
                const actual = internals.bson.Decimal128;
                internals.bson.Decimal128 = new Proxy(actual, {construct(target, args) {
                    ++constructed;
                    return Reflect.construct(target, args);
                }});
                "#,
            )
            .unwrap();

            let mut rows = RawArrayBuf::new();
            rows.push(rawdoc! { "decimal": "42".parse::<mongodb::bson::Decimal128>().unwrap() });
            let mut row = rawdoc! { "duplicate": 1 };
            row.append("duplicate", 2);
            row.append("inner", rawdoc! { "name": "invalid-value-marker" });
            rows.push(row);
            let mut raw = reply(rows).into_bytes();
            let offset = raw
                .windows(b"invalid-value-marker".len())
                .position(|window| window == b"invalid-value-marker")
                .unwrap();
            raw[offset] = 0xff;
            let raw = RawDocumentBuf::from_bytes(raw).unwrap();
            let conv = Conv::new(&ctx).unwrap();
            assert!(matches!(conv.decode_cursor_reply(&raw, CursorReply::Documents), Err(rquickjs::Error::Exception)));
            let error: Object = ctx.catch().get().unwrap();
            assert!(error.get::<_, String>("message").unwrap().starts_with("invalid server reply:"));
            assert_eq!(ctx.eval::<i32, _>("constructed").unwrap(), 0);
        });
    }
}
