//! Shared BSON traversal output for writing a document or only measuring it.

use mongodb::bson::{
    raw::{RawArrayBuf, RawBson, RawDocumentBuf},
    spec::BinarySubtype,
};

const EMPTY_CONTAINER: usize = 5;

pub(super) enum Field {
    Raw(RawBson),
    DocumentLength(usize),
    ValueLength(usize),
}

impl From<RawBson> for Field {
    fn from(value: RawBson) -> Self {
        Self::Raw(value)
    }
}

impl Field {
    pub(super) fn into_raw(self) -> RawBson {
        match self {
            Self::Raw(value) => value,
            _ => unreachable!("measured field has no encoded bytes"),
        }
    }

    pub(super) fn document_len(self) -> Option<usize> {
        match self {
            Self::Raw(RawBson::Document(value)) => Some(value.as_bytes().len()),
            Self::DocumentLength(size) => Some(size),
            _ => None,
        }
    }

    fn len(&self) -> usize {
        match self {
            Self::Raw(value) => raw_value_len(value),
            Self::DocumentLength(size) | Self::ValueLength(size) => *size,
        }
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

pub(super) enum Document {
    Raw(RawDocumentBuf),
    Size(usize),
}

impl Document {
    pub(super) fn new(measure: bool) -> Self {
        if measure {
            Self::Size(EMPTY_CONTAINER)
        } else {
            Self::Raw(RawDocumentBuf::new())
        }
    }

    pub(super) fn append(&mut self, key: &str, value: impl Into<Field>) {
        let value = value.into();
        match self {
            Self::Raw(doc) => doc.append(key, value.into_raw()),
            Self::Size(bytes) => *bytes += 2 + key.len() + value.len(),
        }
    }

    pub(super) fn append_length(&mut self, key_len: usize, value: Field) {
        let Self::Size(bytes) = self else { unreachable!("key bytes required for writing") };
        *bytes += 2 + key_len + value.len();
    }

    pub(super) fn finish(self) -> Field {
        match self {
            Self::Raw(doc) => RawBson::Document(doc).into(),
            Self::Size(bytes) => Field::DocumentLength(bytes),
        }
    }

    pub(super) fn append_fields(&mut self, fields: Field) -> mongodb::bson::raw::Result<()> {
        match self {
            Self::Raw(doc) => {
                let RawBson::Document(fields) = fields.into_raw() else { unreachable!("document expected") };
                for field in &fields {
                    let (key, value) = field?;
                    doc.append_ref(key, value);
                }
            }
            Self::Size(bytes) => *bytes += fields.document_len().expect("document expected") - EMPTY_CONTAINER,
        }
        Ok(())
    }
}

pub(super) enum Array {
    Raw(RawArrayBuf),
    Size(usize),
}

impl Array {
    pub(super) fn new(measure: bool) -> Self {
        if measure {
            Self::Size(EMPTY_CONTAINER)
        } else {
            Self::Raw(RawArrayBuf::new())
        }
    }

    pub(super) fn push(&mut self, index: usize, value: Field) {
        match self {
            Self::Raw(array) => array.push(value.into_raw()),
            Self::Size(bytes) => *bytes += 3 + index.checked_ilog10().unwrap_or(0) as usize + value.len(),
        }
    }

    pub(super) fn finish(self) -> Field {
        match self {
            Self::Raw(array) => RawBson::Array(array).into(),
            Self::Size(bytes) => Field::ValueLength(bytes),
        }
    }
}
