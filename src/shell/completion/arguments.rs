//! MongoDB method argument completions and sampled collection fields.

use std::{collections::BTreeSet, time::Instant};

use rquickjs::{Array, Ctx, Object, Result};

use super::{identifier, member_target};
use crate::{
    active::{Active, NameCache},
    command,
    handles::{valid_database_name, Collection, Database},
    js::{if_ok, object, state},
    pattern::regex,
    settings,
};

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

pub(super) fn arguments(ctx: &Ctx<'_>, line: &str, start: usize) -> Option<Vec<String>> {
    let source = &line[..start];
    let partial = &line[start..];
    if partial.starts_with('$') {
        if let Some(pipeline) = regex!(r"\.aggregate\s*\(\s*\[").find_iter(source).last() {
            let pipeline = &source[pipeline.end()..];
            let stage = regex!(r"(?:^|\},)\s*\{\s*$").is_match(pipeline);
            return Some(filtered(if stage { STAGES } else { EXPRESSIONS }.iter().copied(), partial));
        }
        if query_receiver(source).is_some() {
            return Some(filtered(QUERY_OPERATORS.iter().copied(), partial));
        }
    }
    if regex!(r#"\.createCollection\s*\(\s*(?:'[^']*'|"[^"]*")\s*,\s*\{[^}]*$"#).is_match(source) {
        return Some(filtered(CREATE_OPTIONS.iter().copied(), partial));
    }
    let value = if_ok(ctx, member_target(ctx, query_receiver(source)?)).flatten()?;
    let fields = if_ok(ctx, collection_fields(&Collection::find(value.into_value())?)).unwrap_or_default();
    Some(filtered(fields.iter().map(String::as_str), partial))
}

fn query_receiver(source: &str) -> Option<&str> {
    regex!(r"([A-Za-z_$][A-Za-z0-9_$]*(?:\.[A-Za-z_$][A-Za-z0-9_$]*)*)\.(?:find|findOne|countDocuments|deleteOne|deleteMany|updateOne|updateMany)\s*\(\s*\{[^}]*$")
        .captures(source)?.get(1).map(|receiver| receiver.as_str())
}

fn collection_fields(collection: &Collection<'_>) -> Result<Vec<String>> {
    let ctx = collection.ctx();
    if settings::enabled(ctx, "disableSchemaSampling") {
        return Ok(Vec::new());
    }
    if let Some(cache) = &*state::<Active>(ctx).collection_fields.borrow() {
        if cache.owner == **collection && cache.at.elapsed() <= super::NAME_LIFETIME {
            return Ok(cache.names.clone());
        }
    }

    let command = object!(ctx; "find" => collection.name(), "limit" => 10, "singleBatch" => true, "maxTimeMS" => 500);
    let reply: Object = command::run_on(
        &collection.database(),
        command.into_value(),
        command::Options { operation: command::Operation::Read, ..Default::default() },
        command::Target::Database,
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
    let cache = NameCache { owner: (**collection).clone(), client: None, names: names.clone(), at: Instant::now() };
    state::<Active>(ctx).collection_fields.replace(Some(cache));
    Ok(names)
}

pub(super) fn sibling_database<'js>(
    receiver: &Object<'js>,
    method: &str,
    arguments: &str,
) -> Result<Option<Database<'js>>> {
    if method != "getSiblingDB" {
        return Ok(None);
    }
    let Some(literal) = regex!(r#"^\s*(?:'([^'\\]*)'|"([^"\\]*)")\s*$"#).captures(arguments) else {
        return Ok(None);
    };
    let name = literal.get(1).or_else(|| literal.get(2)).expect("one quoted group matched").as_str();
    if !valid_database_name(name) {
        return Ok(None);
    }
    Database::find(receiver.clone().into_value()).map(|db| db.sibling(name)).transpose()
}
