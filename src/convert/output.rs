//! Typed output modes for the shared JavaScript-to-BSON traversal.

use mongodb::bson::{
    raw::{RawArrayBuf, RawBson, RawDocumentBuf},
    spec::BinarySubtype,
    Binary, RawJavaScriptCodeWithScope,
};
use rquickjs::{Ctx, Error, Object, Result, String as JsString};

use crate::bson_bindings::{binary, bson_error};

const EMPTY_CONTAINER: usize = 5;

pub(super) trait Output {
    type Value;
    type Document: Default;
    type Array: Default;

    fn scalar(value: RawBson) -> Self::Value;
    fn string(value: &JsString<'_>) -> Result<Self::Value>;
    fn uint8(value: &Object<'_>) -> Option<Self::Value>;
    fn scope(code: String, document: Self::Document) -> Self::Value;

    fn document(value: Self::Document) -> Self::Value;
    fn into_document(value: Self::Value) -> Option<Self::Document>;
    fn append(document: &mut Self::Document, key: &str, value: Self::Value);
    fn append_property(document: &mut Self::Document, key: &JsString<'_>, value: Self::Value) -> Result<()>;
    fn append_fields(document: &mut Self::Document, fields: Self::Document) -> mongodb::bson::raw::Result<()>;

    fn array(value: Self::Array) -> Self::Value;
    fn push(array: &mut Self::Array, index: usize, value: Self::Value);
}

pub(super) struct Wire;

impl Output for Wire {
    type Value = RawBson;
    type Document = RawDocumentBuf;
    type Array = RawArrayBuf;

    fn scalar(value: RawBson) -> RawBson {
        value
    }

    fn string(value: &JsString<'_>) -> Result<RawBson> {
        Ok(RawBson::String(bson_string(value)?))
    }

    fn uint8(value: &Object<'_>) -> Option<RawBson> {
        let bytes = binary::uint8_bytes(value)?;
        Some(RawBson::Binary(Binary { subtype: BinarySubtype::Generic, bytes }))
    }

    fn scope(code: String, scope: RawDocumentBuf) -> RawBson {
        RawBson::JavaScriptCodeWithScope(RawJavaScriptCodeWithScope { code, scope })
    }

    fn document(value: RawDocumentBuf) -> RawBson {
        RawBson::Document(value)
    }

    fn into_document(value: RawBson) -> Option<RawDocumentBuf> {
        match value {
            RawBson::Document(document) => Some(document),
            _ => None,
        }
    }

    fn append(document: &mut RawDocumentBuf, key: &str, value: RawBson) {
        document.append(key, value);
    }

    fn append_property(document: &mut RawDocumentBuf, key: &JsString<'_>, value: RawBson) -> Result<()> {
        let name = bson_string(key)?;
        check_key(key.ctx(), &name)?;
        Self::append(document, &name, value);
        Ok(())
    }

    fn append_fields(document: &mut RawDocumentBuf, fields: RawDocumentBuf) -> mongodb::bson::raw::Result<()> {
        for field in &fields {
            let (key, value) = field?;
            document.append_ref(key, value);
        }
        Ok(())
    }

    fn array(value: RawArrayBuf) -> RawBson {
        RawBson::Array(value)
    }

    fn push(array: &mut RawArrayBuf, _: usize, value: RawBson) {
        array.push(value);
    }
}

pub(super) struct Measure;

pub(super) struct ContainerSize(pub(super) usize);

impl Default for ContainerSize {
    fn default() -> Self {
        Self(EMPTY_CONTAINER)
    }
}

pub(super) enum MeasuredValue {
    Document(ContainerSize),
    Array(ContainerSize),
    Scalar(usize),
}

impl MeasuredValue {
    pub(super) fn len(self) -> usize {
        match self {
            Self::Document(size) | Self::Array(size) => size.0,
            Self::Scalar(size) => size,
        }
    }
}

impl Output for Measure {
    type Value = MeasuredValue;
    type Document = ContainerSize;
    type Array = ContainerSize;

    fn scalar(value: RawBson) -> MeasuredValue {
        MeasuredValue::Scalar(raw_value_len(&value))
    }

    fn string(value: &JsString<'_>) -> Result<MeasuredValue> {
        // QuickJS encodes a lone surrogate in three bytes, the same width as
        // the replacement character written by the wire encoder.
        Ok(MeasuredValue::Scalar(value.clone().to_cstring()?.len() + 5))
    }

    fn uint8(value: &Object<'_>) -> Option<MeasuredValue> {
        Some(MeasuredValue::Scalar(binary::uint8_len(value)? + 5))
    }

    fn scope(code: String, document: ContainerSize) -> MeasuredValue {
        MeasuredValue::Scalar(4 + 5 + code.len() + document.0)
    }

    fn document(value: ContainerSize) -> MeasuredValue {
        MeasuredValue::Document(value)
    }

    fn into_document(value: MeasuredValue) -> Option<ContainerSize> {
        match value {
            MeasuredValue::Document(document) => Some(document),
            MeasuredValue::Array(_) | MeasuredValue::Scalar(_) => None,
        }
    }

    fn append(document: &mut ContainerSize, key: &str, value: MeasuredValue) {
        document.0 += 2 + key.len() + value.len();
    }

    fn append_property(document: &mut ContainerSize, key: &JsString<'_>, value: MeasuredValue) -> Result<()> {
        let bytes = key.clone().to_cstring()?;
        // The live CString owns these bytes, including any embedded NULs.
        let raw = unsafe { std::slice::from_raw_parts(bytes.as_ptr().cast::<u8>(), bytes.len()) };
        if raw.contains(&0) {
            check_key(key.ctx(), &bson_string(key)?)?;
        }
        document.0 += 2 + bytes.len() + value.len();
        Ok(())
    }

    fn append_fields(document: &mut ContainerSize, fields: ContainerSize) -> mongodb::bson::raw::Result<()> {
        document.0 += fields.0 - EMPTY_CONTAINER;
        Ok(())
    }

    fn array(value: ContainerSize) -> MeasuredValue {
        MeasuredValue::Array(value)
    }

    fn push(array: &mut ContainerSize, index: usize, value: MeasuredValue) {
        array.0 += array_entry_size(index, value.len());
    }
}

pub(crate) fn array_entry_size(index: usize, value_bytes: usize) -> usize {
    // The element type byte and the decimal index as a NUL-terminated key.
    value_bytes + 3 + index.checked_ilog10().unwrap_or(0) as usize
}

pub(super) fn check_key(ctx: &Ctx<'_>, key: &str) -> Result<()> {
    if key.contains('\0') {
        return Err(bson_error(ctx, format!("key {key} must not contain null bytes")));
    }
    Ok(())
}

pub(super) fn bson_string(text: &JsString<'_>) -> Result<String> {
    match text.to_string() {
        Err(Error::Utf8(_)) => Ok(String::from_utf16_lossy(&crate::shell_core::code_units(text.clone())?)),
        result => result,
    }
}

fn raw_value_len(value: &RawBson) -> usize {
    match value {
        RawBson::Double(_) | RawBson::Int64(_) | RawBson::DateTime(_) | RawBson::Timestamp(_) => 8,
        RawBson::Int32(_) => 4,
        RawBson::Boolean(_) => 1,
        RawBson::Null | RawBson::Undefined | RawBson::MinKey | RawBson::MaxKey => 0,
        RawBson::ObjectId(_) => 12,
        RawBson::Decimal128(_) => 16,
        RawBson::String(s) | RawBson::Symbol(s) | RawBson::JavaScriptCode(s) => s.len() + 5,
        RawBson::Document(doc) => doc.as_bytes().len(),
        RawBson::Array(items) => items.as_bytes().len(),
        RawBson::Binary(binary) => {
            binary.bytes.len() + 5 + if binary.subtype == BinarySubtype::BinaryOld { 4 } else { 0 }
        }
        RawBson::RegularExpression(regex) => regex.pattern.len() + regex.options.len() + 2,
        RawBson::JavaScriptCodeWithScope(value) => 4 + 5 + value.code.len() + value.scope.as_bytes().len(),
        RawBson::DbPointer(_) => {
            // The shell cannot encode DBPointer directly. Let the BSON crate
            // account for this value if it is ever returned by an adapter.
            let mut element = RawDocumentBuf::new();
            element.append_ref("", value.as_raw_bson_ref());
            element.as_bytes().len() - EMPTY_CONTAINER - 2
        }
    }
}
