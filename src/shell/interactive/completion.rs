//! MongoDB method argument completions and sampled collection fields.

use std::{collections::BTreeSet, time::Duration};

use rquickjs::{Array, Ctx, Object, Result};

use super::{identifier, ignored, member_target};
use crate::{command, database, engine::msh, js::object};

const STAGES: &[&str] = &[
    "$addFields",
    "$bucket",
    "$bucketAuto",
    "$changeStream",
    "$collStats",
    "$count",
    "$densify",
    "$documents",
    "$facet",
    "$fill",
    "$geoNear",
    "$graphLookup",
    "$group",
    "$indexStats",
    "$limit",
    "$lookup",
    "$match",
    "$merge",
    "$out",
    "$project",
    "$redact",
    "$replaceRoot",
    "$replaceWith",
    "$sample",
    "$search",
    "$searchMeta",
    "$set",
    "$setWindowFields",
    "$skip",
    "$sort",
    "$sortByCount",
    "$unionWith",
    "$unset",
    "$unwind",
    "$vectorSearch",
];

const EXPRESSIONS: &[&str] = &[
    "$abs",
    "$accumulator",
    "$add",
    "$addToSet",
    "$and",
    "$arrayElemAt",
    "$arrayToObject",
    "$avg",
    "$bottom",
    "$bottomN",
    "$ceil",
    "$concat",
    "$concatArrays",
    "$cond",
    "$convert",
    "$dateAdd",
    "$dateDiff",
    "$dateFromString",
    "$dateToString",
    "$divide",
    "$eq",
    "$filter",
    "$first",
    "$firstN",
    "$floor",
    "$function",
    "$getField",
    "$gt",
    "$gte",
    "$ifNull",
    "$in",
    "$isArray",
    "$isNumber",
    "$last",
    "$lastN",
    "$let",
    "$literal",
    "$lt",
    "$lte",
    "$map",
    "$max",
    "$maxN",
    "$median",
    "$mergeObjects",
    "$min",
    "$minN",
    "$mod",
    "$multiply",
    "$ne",
    "$not",
    "$objectToArray",
    "$or",
    "$percentile",
    "$pow",
    "$push",
    "$range",
    "$reduce",
    "$regexMatch",
    "$replaceAll",
    "$reverseArray",
    "$round",
    "$setDifference",
    "$setEquals",
    "$setIntersection",
    "$setUnion",
    "$size",
    "$slice",
    "$sortArray",
    "$split",
    "$sqrt",
    "$stdDevPop",
    "$stdDevSamp",
    "$strLenCP",
    "$substrCP",
    "$subtract",
    "$sum",
    "$switch",
    "$toBool",
    "$toDate",
    "$toDecimal",
    "$toDouble",
    "$toInt",
    "$toLong",
    "$toLower",
    "$toObjectId",
    "$toString",
    "$toUpper",
    "$top",
    "$topN",
    "$trim",
    "$trunc",
    "$type",
    "$zip",
];

const CREATE_OPTIONS: &[&str] = &[
    "autoIndexId",
    "capped",
    "changeStreamPreAndPostImages",
    "clusteredIndex",
    "collation",
    "expireAfterSeconds",
    "indexOptionDefaults",
    "max",
    "size",
    "storageEngine",
    "timeseries",
    "validate",
    "validationAction",
    "validationLevel",
    "validator",
    "writeConcern",
];

const QUERY_OPERATORS: &[&str] = &[
    "$all",
    "$and",
    "$bitsAllClear",
    "$bitsAllSet",
    "$bitsAnyClear",
    "$bitsAnySet",
    "$elemMatch",
    "$eq",
    "$exists",
    "$expr",
    "$geoIntersects",
    "$geoWithin",
    "$gt",
    "$gte",
    "$in",
    "$jsonSchema",
    "$lt",
    "$lte",
    "$mod",
    "$ne",
    "$near",
    "$nearSphere",
    "$nin",
    "$nor",
    "$not",
    "$or",
    "$regex",
    "$size",
    "$text",
    "$type",
    "$where",
];

fn filtered<'js>(values: impl IntoIterator<Item = &'js str>, prefix: &str) -> Vec<String> {
    values.into_iter().filter(|value| value.starts_with(prefix)).map(str::to_owned).collect()
}

pub(super) fn arguments(ctx: &Ctx<'_>, line: &str, start: usize) -> Result<Option<Vec<String>>> {
    let source = &line[..start];
    let partial = &line[start..];
    if partial.starts_with('$') {
        if let Some(pipeline) = regex!(r"\.aggregate\s*\(\s*\[").find_iter(source).last() {
            let pipeline = &source[pipeline.end()..];
            let stage = regex!(r"(?:^|\},)\s*\{\s*$").is_match(pipeline);
            return Ok(Some(filtered(if stage { STAGES } else { EXPRESSIONS }.iter().copied(), partial)));
        }
        if query_receiver(source).is_some() {
            return Ok(Some(filtered(QUERY_OPERATORS.iter().copied(), partial)));
        }
    }
    if regex!(r#"\.createCollection\s*\(\s*(?:'[^']*'|"[^"]*")\s*,\s*\{[^}]*$"#).is_match(source) {
        return Ok(Some(filtered(CREATE_OPTIONS.iter().copied(), partial)));
    }
    if let Some(receiver) = query_receiver(source) {
        if let Some(value) = ignored(ctx, member_target(ctx, receiver)).flatten() {
            if let Some(collection) = value.as_object() {
                let kind = crate::help::shell_type(&value)?.get::<Option<String>>()?;
                if kind.as_deref() == Some("Collection") {
                    let fields = ignored(ctx, collection_fields(collection)).unwrap_or_default();
                    return Ok(Some(filtered(fields.iter().map(String::as_str), partial)));
                }
            }
        }
    }
    Ok(None)
}

fn query_receiver(source: &str) -> Option<&str> {
    regex!(r"([A-Za-z_$][A-Za-z0-9_$]*(?:\.[A-Za-z_$][A-Za-z0-9_$]*)*)\.(?:find|findOne|countDocuments|deleteOne|deleteMany|updateOne|updateMany)\s*\(\s*\{[^}]*$")
        .captures(source)?.get(1).map(|receiver| receiver.as_str())
}

fn collection_fields(collection: &Object<'_>) -> Result<Vec<String>> {
    let ctx = collection.ctx();
    let database: Object = collection.get("_database")?;
    let name: String = collection.get("_name")?;
    let caches = msh(ctx);
    let elapsed = |cache: &Object<'_>| -> Result<Duration> {
        let then: f64 = cache.get("at")?;
        Ok(Duration::from_secs_f64((super::now_seconds() - then).max(0.0)))
    };
    if let Some(cache) = caches.get::<_, Option<Object>>("collectionFieldCache")? {
        if cache.get::<_, Object>("collection")? == *collection && elapsed(&cache)? <= Duration::from_secs(5) {
            return cache.get("names");
        }
    }

    let command = object!(ctx; "find" => name, "limit" => 10, "singleBatch" => true, "maxTimeMS" => 500);
    let reply: Object = database::execute(
        &database,
        command.into_value(),
        command::Options { operation: command::Operation::Read, ..Default::default() },
        database::CommandTarget::Database,
    )?;
    let batch: Array = reply.get::<_, Object>("cursor")?.get("firstBatch")?;
    let mut names = BTreeSet::new();
    for document in batch.iter::<Object>() {
        for key in document?.keys::<String>() {
            let key = key?;
            if identifier(&key) {
                names.insert(key);
            }
        }
    }
    let names: Vec<_> = names.into_iter().collect();
    caches.set(
        "collectionFieldCache",
        object!(ctx; "collection" => collection.clone(), "at" => super::now_seconds(),
        "names" => names.clone()),
    )?;
    Ok(names)
}

pub(super) fn sibling_database<'js>(
    receiver: &Object<'js>,
    method: &str,
    arguments: &str,
) -> Result<Option<Object<'js>>> {
    if method != "getSiblingDB" {
        return Ok(None);
    }
    let Some(literal) = regex!(r#"^\s*(?:'([^'\\]*)'|"([^"\\]*)")\s*$"#).captures(arguments) else {
        return Ok(None);
    };
    let name = literal.get(1).or_else(|| literal.get(2)).expect("one quoted group matched").as_str();
    if !database::valid_database_name(name) {
        return Ok(None);
    }
    if let Some(session) = receiver.get::<_, Option<Object>>("_session")? {
        database::cached(database::Owner::Session(&session), name).map(Some)
    } else if let Some(mongo) = receiver.get::<_, Option<Object>>("_mongo")? {
        database::cached(database::Owner::Connection(&mongo), name).map(Some)
    } else {
        Ok(None)
    }
}
