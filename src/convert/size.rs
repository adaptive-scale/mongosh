//! Count bytes in an already converted BSON document without copying its payload.

use mongodb::bson::{spec::BinarySubtype, Bson, Document};

const DOCUMENT_OVERHEAD: usize = 5; // Length prefix and trailing NUL.

pub(super) fn document_size(document: &Document) -> Option<usize> {
    let size = document.iter().try_fold(DOCUMENT_OVERHEAD, |total, (key, value)| {
        if key.as_bytes().contains(&0) {
            return None;
        }
        // Element type, NUL-terminated key, and value.
        total.checked_add(key.len() + 2)?.checked_add(value_size(value)?)
    })?;
    (size <= i32::MAX as usize).then_some(size)
}

fn value_size(value: &Bson) -> Option<usize> {
    Some(match value {
        Bson::Double(_) | Bson::Int64(_) | Bson::Timestamp(_) | Bson::DateTime(_) => 8,
        Bson::Int32(_) => 4,
        Bson::Boolean(_) => 1,
        Bson::Null | Bson::Undefined | Bson::MinKey | Bson::MaxKey => 0,
        Bson::ObjectId(_) => 12,
        Bson::Decimal128(_) => 16,
        Bson::String(s) | Bson::Symbol(s) | Bson::JavaScriptCode(s) => s.len() + 5,
        Bson::Document(document) => document_size(document)?,
        Bson::Array(values) => values.iter().enumerate().try_fold(DOCUMENT_OVERHEAD, |total, (index, value)| {
            let digits = index.checked_ilog10().unwrap_or(0) as usize + 1;
            total.checked_add(digits + 2)?.checked_add(value_size(value)?)
        })?,
        Bson::Binary(binary) => {
            let legacy_prefix = if binary.subtype == BinarySubtype::BinaryOld { 4 } else { 0 };
            5 + legacy_prefix + binary.bytes.len()
        }
        Bson::RegularExpression(regex) => {
            if regex.pattern.as_bytes().contains(&0) || regex.options.as_bytes().contains(&0) {
                return None;
            }
            regex.pattern.len() + regex.options.len() + 2
        }
        Bson::JavaScriptCodeWithScope(value) => 4 + value.code.len() + 5 + document_size(&value.scope)?,
        Bson::DbPointer(_) => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mongodb::bson::{doc, oid::ObjectId, Binary, DateTime, Decimal128, JavaScriptCodeWithScope, Regex, Timestamp};

    #[test]
    fn sizing_agrees_with_the_wire_serializer() {
        let document = doc! {
            "double": 1.5, "int32": 42, "long": i64::MAX,
            "timestamp": Timestamp { time: 4, increment: 9 }, "date": DateTime::from_millis(95),
            "oid": ObjectId::from_bytes([1; 12]), "decimal": "42.5".parse::<Decimal128>().unwrap(),
            "false": false, "null": Bson::Null, "undefined": Bson::Undefined,
            "minimum": Bson::MinKey, "maximum": Bson::MaxKey, "string": "a\0🦊",
            "legacySymbol": Bson::Symbol("text".to_owned()),
            "code": Bson::JavaScriptCode("() => 5".to_owned()),
            "scoped": JavaScriptCodeWithScope { code: "x".to_owned(), scope: doc! {"x": 1} },
            "é": doc! {"nested": vec![Bson::Null; 101]},
            "regex": Regex { pattern: "\\w+".to_owned(), options: "im".to_owned() },
            "binary": Binary { subtype: BinarySubtype::Generic, bytes: vec![1; 1024] },
            "oldBinary": Binary { subtype: BinarySubtype::BinaryOld, bytes: vec![2; 32] },
        };
        assert_eq!(document_size(&document), Some(mongodb::bson::to_vec(&document).unwrap().len()));
        let invalid = doc! {"regex": Regex { pattern: "a\0b".to_owned(), options: String::new() }};
        assert_eq!(document_size(&invalid), None);
        assert!(mongodb::bson::to_vec(&invalid).is_err());
    }
}
