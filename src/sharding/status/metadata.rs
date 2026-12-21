//! Bounded metadata reads for the sh.status() report.

use std::collections::HashMap;

use mongodb::bson::{doc, Binary, Bson, Document, Regex};
use rquickjs::{Array, Object, Result, Value};

use super::{aggregate, collection, document, find, sort};
use crate::convert::Conv;

const QUERY_BATCH_SIZE: usize = 128;

fn database_prefix(name: &str) -> Regex {
    Regex { pattern: format!("^{}\\.", regex::escape(name)), options: String::new() }
}

fn rows<'js>(source: &Object<'js>, query: Document, projection: Document, order: Document) -> Result<Array<'js>> {
    let ctx = source.ctx();
    let cursor = sort(find(source, (document(ctx, query)?, document(ctx, projection)?))?, order)?;
    super::call(&cursor, "toArray", ())
}

pub(super) fn collections<'js>(
    config: &Object<'js>,
    database_names: &[&str],
) -> Result<HashMap<String, Vec<Object<'js>>>> {
    let mut by_database = HashMap::<_, Vec<_>>::new();
    let source = collection(config, "collections")?;
    for names in database_names.chunks(QUERY_BATCH_SIZE) {
        let prefixes: Vec<_> = names.iter().map(|name| database_prefix(name)).collect();
        let found = rows(
            &source,
            doc! { "_id": { "$in": prefixes }, "$or": [{ "unsplittable": { "$exists": false } }, { "unsplittable": false }] },
            doc! { "_id": 1, "key": 1, "unique": 1, "noBalance": 1, "uuid": 1, "timestamp": 1 },
            doc! { "_id": 1 },
        )?;
        for entry in found.iter::<Object>() {
            let entry = entry?;
            let namespace: String = entry.get("_id")?;
            if let Some((database, _)) = namespace.split_once('.') {
                by_database.entry(database.to_owned()).or_default().push(entry);
            }
        }
    }
    Ok(by_database)
}

pub(super) fn collections_for_database<'js>(config: &Object<'js>, name: &str) -> Result<Array<'js>> {
    let query = doc! { "_id": database_prefix(name), "$or": [{ "unsplittable": { "$exists": false } }, { "unsplittable": false }] };
    let cursor = find(&collection(config, "collections")?, (document(config.ctx(), query)?,))?;
    super::call(&sort(cursor, doc! { "_id": 1 })?, "toArray", ())
}

#[derive(Clone, Hash, Eq, PartialEq)]
pub(super) enum ChunkKey {
    Uuid(Binary),
    Namespace(String),
}

impl ChunkKey {
    pub(super) fn for_entry(entry: &Object<'_>, namespace: &str) -> Result<Option<Self>> {
        let filter = crate::sharding::chunk_filter(entry, || entry.get("_id"))?;
        let uuid: Value = filter.get("uuid")?;
        if uuid.is_undefined() && !filter.contains_key("uuid")? {
            return Ok(Some(Self::Namespace(namespace.to_owned())));
        }
        let value = Conv::new(entry.ctx())?.to_bson_value(&uuid)?;
        Ok(Self::decode("uuid", value))
    }

    fn decode(field: &str, value: Bson) -> Option<Self> {
        match (field, value) {
            ("ns", Bson::String(namespace)) => Some(Self::Namespace(namespace)),
            ("uuid", Bson::Binary(uuid)) => Some(Self::Uuid(uuid)),
            _ => None,
        }
    }

    fn field_and_value(&self) -> (&'static str, Bson) {
        match self {
            Self::Uuid(uuid) => ("uuid", Bson::Binary(uuid.clone())),
            Self::Namespace(namespace) => ("ns", Bson::String(namespace.clone())),
        }
    }
}

#[derive(Default)]
pub(super) struct Chunks<'js> {
    pub counts: Vec<Object<'js>>,
    pub total: f64,
    pub details: Vec<Object<'js>>,
}

pub(super) fn chunks<'js>(
    source: &Object<'js>,
    keys: &[ChunkKey],
    verbose: bool,
) -> Result<HashMap<ChunkKey, Chunks<'js>>> {
    let conv = Conv::new(source.ctx())?;
    let mut result = HashMap::<_, Chunks<'js>>::new();
    for field in ["uuid", "ns"] {
        let ids: Vec<_> = keys
            .iter()
            .filter_map(|key| {
                let (key_field, value) = key.field_and_value();
                (key_field == field).then_some(value)
            })
            .collect();
        let field_ref = format!("${field}");
        for ids in ids.chunks(QUERY_BATCH_SIZE) {
            let grouped = aggregate(
                source,
                vec![
                    doc! { "$match": { field: { "$in": ids.to_vec() } } },
                    doc! { "$group": { "_id": { "key": &field_ref, "shard": "$shard" }, "nChunks": { "$sum": 1 } } },
                    doc! { "$project": { "_id": 0, "key": "$_id.key", "shard": "$_id.shard", "nChunks": 1 } },
                    doc! { "$sort": { "shard": 1 } },
                ],
            )?;
            for row in grouped.iter::<Object>() {
                let row = row?;
                let key: Value = row.get("key")?;
                if let Some(key) = ChunkKey::decode(field, conv.to_bson_value(&key)?) {
                    let entry = result.entry(key).or_default();
                    entry.total += row.get::<_, rquickjs::Coerced<f64>>("nChunks")?.0;
                    entry.counts.push(row);
                }
            }

            // Large collections are counted on the server. Query their chunk
            // documents only if the report will actually print the ranges.
            let printable: Vec<_> = ids
                .iter()
                .filter(|value| {
                    verbose
                        || ChunkKey::decode(field, (*value).clone())
                            .and_then(|key| result.get(&key))
                            .is_none_or(|entry| super::show_chunk_details(entry.total, verbose))
                })
                .cloned()
                .collect();
            if printable.is_empty() {
                continue;
            }
            let found = rows(
                source,
                doc! { field: { "$in": printable } },
                doc! { "_id": 0, field: 1, "min": 1, "max": 1, "shard": 1, "lastmod": 1, "jumbo": 1 },
                doc! { "min": 1 },
            )?;
            for row in found.iter::<Object>() {
                let row = row?;
                let key: Value = row.get(field)?;
                if let Some(key) = ChunkKey::decode(field, conv.to_bson_value(&key)?) {
                    result.entry(key).or_default().details.push(row);
                }
            }
        }
    }
    Ok(result)
}

pub(super) fn tags<'js>(config: &Object<'js>, names: &[&str]) -> Result<HashMap<String, Vec<Object<'js>>>> {
    let mut result = HashMap::<_, Vec<_>>::new();
    let source = collection(config, "tags")?;
    for names in names.chunks(QUERY_BATCH_SIZE) {
        let found = rows(
            &source,
            doc! { "ns": { "$in": names.to_vec() } },
            doc! { "_id": 0, "ns": 1, "tag": 1, "min": 1, "max": 1 },
            doc! { "min": 1 },
        )?;
        for row in found.iter::<Object>() {
            let row = row?;
            result.entry(row.get("ns")?).or_default().push(row);
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mongodb::bson::spec::BinarySubtype;

    #[test]
    fn groups_namespace_and_uuid_chunks_without_reading_hidden_ranges() {
        let engine = crate::engine::Engine::new().unwrap();
        engine
            .context()
            .with(|ctx| -> Result<()> {
                let source: Object = ctx.eval(
                    r#"
                (() => {
                    const uuid = UUID("00000000-0000-0000-0000-000000000001");
                    const modern = {_id: "test.modern", timestamp: Timestamp({t: 1, i: 1}), uuid};
                    const legacy = {_id: "test.legacy"};
                    return {
                        modern, legacy,
                        aggregate(pipeline) {
                            if (pipeline[0].$match.uuid) {
                                return {toArray() { return [{key: uuid, shard: "s0", nChunks: 21}]; }};
                            }
                            if (pipeline[0].$match.ns.$in[0] !== "test.legacy") throw Error("wrong namespace");
                            return {toArray() { return [{key: "test.legacy", shard: "s1", nChunks: 1}]; }};
                        },
                        find(filter) {
                            if (filter.uuid) throw Error("nonverbose status read hidden ranges");
                            return {sort() { return this; }, toArray() {
                                return [{ns: filter.ns.$in[0], min: {x: 0}, max: {x: 1}}];
                            }};
                        }
                    };
                })()
            "#,
                )?;
                let modern = ChunkKey::for_entry(&source.get("modern")?, "test.modern")?.unwrap();
                let legacy = ChunkKey::for_entry(&source.get("legacy")?, "test.legacy")?.unwrap();
                let expected = Binary { subtype: BinarySubtype::Uuid, bytes: [0; 15].into_iter().chain([1]).collect() };
                assert!(matches!(&modern, ChunkKey::Uuid(binary) if *binary == expected));
                assert!(matches!(&legacy, ChunkKey::Namespace(name) if name == "test.legacy"));
                let groups = chunks(&source, &[modern.clone(), legacy.clone()], false)?;
                assert_eq!(groups[&modern].total, 21.0);
                assert!(groups[&modern].details.is_empty());
                assert_eq!(groups[&legacy].total, 1.0);
                assert_eq!(groups[&legacy].details.len(), 1);
                Ok(())
            })
            .unwrap();
    }
}
