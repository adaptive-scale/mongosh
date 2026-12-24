//! Convert shell read preferences into driver selection criteria.

use std::time::Duration;

use mongodb::{
    bson::{self, Bson},
    options::{HedgedReadOptions, ReadPreference, ReadPreferenceOptions, SelectionCriteria, TagSet},
};
use rquickjs::{Ctx, Exception, Object, Result as JsResult, Value};

use super::Selection;
use crate::{
    convert::Conv,
    errors::ErrorClass,
    js::{object, truthy},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReadPreferenceMode {
    Primary,
    PrimaryPreferred,
    Secondary,
    SecondaryPreferred,
    Nearest,
}

impl ReadPreferenceMode {
    pub(crate) fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "primary" => Self::Primary,
            "primaryPreferred" => Self::PrimaryPreferred,
            "secondary" => Self::Secondary,
            "secondaryPreferred" => Self::SecondaryPreferred,
            "nearest" => Self::Nearest,
            _ => return None,
        })
    }
}

pub(crate) fn parse_read_preference<'js>(
    ctx: &Ctx<'js>,
    conv: &Conv<'js>,
    value: &Value<'js>,
) -> JsResult<Option<SelectionCriteria>> {
    let Some(obj) = value.as_object() else { return Ok(None) };
    let mode: Value = obj.get("mode")?;
    let Some(mode) = mode.as_string() else { return Ok(None) };
    let mode = mode.to_string()?;

    let mut tag_sets: Option<Vec<TagSet>> = None;
    for key in ["tagSet", "tags", "tagSets"] {
        let raw: Value = obj.get(key)?;
        if let Some(arr) = raw.as_array() {
            let mut sets = Vec::new();
            for i in 0..arr.len() {
                let item: Value = arr.get(i)?;
                let doc = conv.to_document(&item)?;
                sets.push(doc.into_iter().map(|(k, v)| (k, bson_to_plain_string(&v))).collect::<TagSet>());
            }
            tag_sets = Some(sets);
            break;
        }
    }
    let max_staleness =
        obj.get::<_, Value>("maxStalenessSeconds")?.as_number().filter(|n| *n > 0.0).map(Duration::from_secs_f64);
    let hedge = parse_hedge(ctx, conv, obj, ErrorClass::MongoServerError)?;
    #[expect(deprecated, reason = "the server ignores hedged reads since 8.0, but scripts can still ask for them")]
    let options = if tag_sets.is_some() || max_staleness.is_some() || hedge.is_some() {
        Some(ReadPreferenceOptions::builder().tag_sets(tag_sets).max_staleness(max_staleness).hedge(hedge).build())
    } else {
        None
    };
    let mode = ReadPreferenceMode::parse(&mode)
        .ok_or_else(|| Exception::throw_type(ctx, &format!("Invalid read preference mode \"{mode}\"")))?;
    let pref = match mode {
        ReadPreferenceMode::Primary => ReadPreference::Primary,
        ReadPreferenceMode::PrimaryPreferred => ReadPreference::PrimaryPreferred { options },
        ReadPreferenceMode::Secondary => ReadPreference::Secondary { options },
        ReadPreferenceMode::SecondaryPreferred => ReadPreference::SecondaryPreferred { options },
        ReadPreferenceMode::Nearest => ReadPreference::Nearest { options },
    };
    Ok(Some(SelectionCriteria::ReadPreference(pref)))
}

pub(crate) fn validate_connection_hedge<'js>(ctx: &Ctx<'js>, preference: &Object<'js>) -> JsResult<()> {
    parse_hedge(ctx, &Conv::new(ctx)?, preference, ErrorClass::MongoServerSelectionError).map(|_| ())
}

fn parse_hedge<'js>(
    ctx: &Ctx<'js>,
    conv: &Conv<'js>,
    preference: &Object<'js>,
    class: ErrorClass,
) -> JsResult<Option<HedgedReadOptions>> {
    let hedge: Value = preference.get("hedge")?;
    if !truthy(&hedge)? {
        return Ok(None);
    }
    // Keep the reference error class while validating the BSON shape locally.
    let invalid = |code, message: String| {
        let response = object!(ctx; "code" => code);
        let error = crate::errors::construct(ctx, class, (message, response))?;
        error.set("code", code)?;
        Err(ctx.throw(error.into_value()))
    };
    let hedge = conv.to_bson_value(&hedge)?;
    let Bson::Document(hedge) = hedge else {
        return invalid(
            14,
            format!(
                "BSON field 'readPreference.hedge' is the wrong type '{}', expected type 'object'",
                hedge_type(&hedge),
            ),
        );
    };
    let mut enabled = None;
    for (field, value) in hedge {
        match (field.as_str(), value) {
            ("enabled", Bson::Boolean(value)) => enabled = Some(value),
            ("enabled", Bson::Null | Bson::Undefined) => {}
            ("enabled", value) => {
                return invalid(
                    14,
                    format!(
                        "BSON field 'readPreference.hedge.enabled' is the wrong type '{}', expected type 'bool'",
                        hedge_type(&value),
                    ),
                )
            }
            _ => return invalid(40415, format!("BSON field 'readPreference.hedge.{field}' is an unknown field.")),
        }
    }
    Ok(enabled.map(|value| HedgedReadOptions::builder().enabled(value).build()))
}

fn hedge_type(value: &Bson) -> &'static str {
    use bson::spec::ElementType;
    match value.element_type() {
        ElementType::Double => "double",
        ElementType::String => "string",
        ElementType::EmbeddedDocument => "object",
        ElementType::Array => "array",
        ElementType::Binary => "binData",
        ElementType::Undefined => "undefined",
        ElementType::ObjectId => "objectId",
        ElementType::Boolean => "bool",
        ElementType::DateTime => "date",
        ElementType::Null => "null",
        ElementType::RegularExpression => "regex",
        ElementType::DbPointer => "dbPointer",
        ElementType::JavaScriptCode => "javascript",
        ElementType::Symbol => "symbol",
        ElementType::JavaScriptCodeWithScope => "javascriptWithScope",
        ElementType::Int32 => "int",
        ElementType::Timestamp => "timestamp",
        ElementType::Int64 => "long",
        ElementType::Decimal128 => "decimal",
        ElementType::MinKey => "minKey",
        ElementType::MaxKey => "maxKey",
    }
}

fn bson_to_plain_string(value: &Bson) -> String {
    match value {
        Bson::String(s) => s.clone(),
        other => other.to_string(),
    }
}

pub(crate) fn selection_criteria<'js>(
    ctx: &Ctx<'js>,
    conv: &Conv<'js>,
    selection: Selection<'js>,
) -> JsResult<Option<SelectionCriteria>> {
    match selection {
        Selection::DriverDefault => Ok(None),
        Selection::Primary => Ok(Some(SelectionCriteria::ReadPreference(ReadPreference::Primary))),
        Selection::Explicit(value) => parse_read_preference(ctx, conv, &value),
    }
}
