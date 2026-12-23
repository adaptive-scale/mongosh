//! Bounded metadata reads for the sh.status() report.

use std::collections::HashMap;

use mongodb::bson::{doc, Binary, Bson, Document, Regex};
use rquickjs::{Array, Coerced, Object, Result, Value};

use super::{aggregate, call, document, find, sort};
use crate::{
    convert::Conv,
    handles::{Collection, Database},
    js::object,
};

const QUERY_BATCH_SIZE: usize = 128;

fn database_prefix(name: &str) -> Regex {
    Regex { pattern: format!("^{}\\.", regex::escape(name)), options: String::new() }
}

fn rows<'js>(source: &Collection<'js>, query: Document, projection: Document, order: Document) -> Result<Array<'js>> {
    let ctx = source.ctx();
    let cursor = sort(find(source, (document(ctx, query)?, document(ctx, projection)?))?, order)?;
    call(&cursor, "toArray", ())
}

fn collections<'js>(config: &Database<'js>, database_names: &[&str]) -> Result<HashMap<String, Vec<Object<'js>>>> {
    let mut by_database = HashMap::<_, Vec<_>>::new();
    let source = config.collection("collections")?;
    for names in database_names.chunks(QUERY_BATCH_SIZE) {
        let prefixes: Vec<_> = names.iter().map(|name| database_prefix(name)).collect();
        let found = rows(
            &source,
            doc! { "_id": { "$in": prefixes }, "$or": [{ "unsplittable": { "$exists": false } }, { "unsplittable": false }] },
            doc! {
                "_id": 1, "key": 1, "unique": 1, "noBalance": 1, "permitMigrations": 1, "allowMigrations": 1,
                "uuid": 1, "timestamp": 1,
            },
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

fn collections_for_database<'js>(config: &Database<'js>, name: &str) -> Result<Array<'js>> {
    let query = doc! { "_id": database_prefix(name), "$or": [{ "unsplittable": { "$exists": false } }, { "unsplittable": false }] };
    let cursor = find(&config.collection("collections")?, (document(config.ctx(), query)?,))?;
    call(&sort(cursor, doc! { "_id": 1 })?, "toArray", ())
}

#[derive(Clone, Hash, Eq, PartialEq)]
enum ChunkKey {
    Uuid(Binary),
    Namespace(String),
}

impl ChunkKey {
    fn for_entry(entry: &Object<'_>, namespace: &str) -> Result<Option<Self>> {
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

type ChunksByKey<'js> = HashMap<ChunkKey, Chunks<'js>>;

/// Reads the chunks of collections that one field of the chunk identifies.
struct ChunkQuery<'a, 'js> {
    source: &'a Collection<'js>,
    conv: Conv<'js>,
    field: &'static str,
}

impl<'js> ChunkQuery<'_, 'js> {
    fn add_counts(&self, ids: &[Bson], result: &mut ChunksByKey<'js>) -> Result<()> {
        let field = self.field;
        let grouped = aggregate(
            self.source,
            vec![
                doc! { "$match": { field: { "$in": ids.to_vec() } } },
                doc! { "$group": { "_id": { "key": format!("${field}"), "shard": "$shard" }, "nChunks": { "$sum": 1 } } },
                doc! { "$project": { "_id": 0, "key": "$_id.key", "shard": "$_id.shard", "nChunks": 1 } },
                doc! { "$sort": { "shard": 1 } },
            ],
        )?;
        self.for_each(&grouped, "key", result, |chunks, row| {
            chunks.total += row.get::<_, Coerced<f64>>("nChunks")?.0;
            chunks.counts.push(row);
            Ok(())
        })
    }

    fn add_ranges(&self, ids: Vec<Bson>, result: &mut ChunksByKey<'js>) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let found = rows(
            self.source,
            doc! { self.field: { "$in": ids } },
            doc! { "_id": 0, self.field: 1, "min": 1, "max": 1, "shard": 1, "lastmod": 1, "jumbo": 1 },
            doc! { "min": 1 },
        )?;
        self.for_each(&found, self.field, result, |chunks, row| {
            chunks.details.push(row);
            Ok(())
        })
    }

    /// Add rows to the chunks of the collections that they belong to.
    fn for_each(
        &self,
        rows: &Array<'js>,
        key_field: &str,
        result: &mut ChunksByKey<'js>,
        add: impl Fn(&mut Chunks<'js>, Object<'js>) -> Result<()>,
    ) -> Result<()> {
        for row in rows.iter::<Object>() {
            let row = row?;
            let key: Value = row.get(key_field)?;
            if let Some(key) = ChunkKey::decode(self.field, self.conv.to_bson_value(&key)?) {
                add(result.entry(key).or_default(), row)?;
            }
        }
        Ok(())
    }
}

fn chunks<'js>(source: &Collection<'js>, keys: &[ChunkKey], verbose: bool) -> Result<ChunksByKey<'js>> {
    let mut result = ChunksByKey::new();
    for field in ["uuid", "ns"] {
        let query = ChunkQuery { source, conv: Conv::new(source.ctx())?, field };
        let ids = keys.iter().map(ChunkKey::field_and_value).filter(|(key_field, _)| *key_field == field);
        let ids: Vec<_> = ids.map(|(_, value)| value).collect();
        for ids in ids.chunks(QUERY_BATCH_SIZE) {
            query.add_counts(ids, &mut result)?;
            // Large collections are counted on the server. Query their chunk
            // documents only if the report will actually print the ranges.
            let is_printable = |id: &&Bson| {
                ChunkKey::decode(field, (*id).clone())
                    .and_then(|key| result.get(&key))
                    .is_none_or(|chunks| super::show_chunk_details(chunks.total, verbose))
            };
            let printable = ids.iter().filter(is_printable).cloned().collect();
            query.add_ranges(printable, &mut result)?;
        }
    }
    Ok(result)
}

fn tags<'js>(config: &Database<'js>, names: &[&str]) -> Result<HashMap<String, Vec<Object<'js>>>> {
    let mut result = HashMap::<_, Vec<_>>::new();
    let source = config.collection("tags")?;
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

struct Snapshot<'js> {
    collections: HashMap<String, Vec<Object<'js>>>,
    keys: HashMap<String, ChunkKey>,
    chunks: HashMap<ChunkKey, Chunks<'js>>,
    tags: HashMap<String, Vec<Object<'js>>>,
}

impl<'js> Snapshot<'js> {
    fn load(config: &Database<'js>, chunk_source: &Collection<'js>, databases: &[&str], verbose: bool) -> Result<Self> {
        let collections = collections(config, databases)?;
        let mut keys = HashMap::new();
        for entry in collections.values().flatten() {
            let namespace: String = entry.get("_id")?;
            if let Some(key) = ChunkKey::for_entry(entry, &namespace)? {
                keys.insert(namespace, key);
            }
        }
        let query_keys = keys.values().cloned().collect::<Vec<_>>();
        let chunks = chunks(chunk_source, &query_keys, verbose)?;
        let namespaces = keys.keys().map(String::as_str).collect::<Vec<_>>();
        let tags = tags(config, &namespaces)?;
        Ok(Self { collections, keys, chunks, tags })
    }
}

/// A real config database can use a batched snapshot. Caller-provided
/// databases keep their per-collection reads and JavaScript query arguments.
pub(super) struct Reader<'a, 'js> {
    config: &'a Database<'js>,
    chunks: &'a Collection<'js>,
    verbose: bool,
    snapshot: Option<Snapshot<'js>>,
}

impl<'a, 'js> Reader<'a, 'js> {
    pub(super) fn new(
        config: &'a Database<'js>,
        chunks: &'a Collection<'js>,
        names: &[&str],
        verbose: bool,
        batched: bool,
    ) -> Result<Self> {
        let snapshot = batched.then(|| Snapshot::load(config, chunks, names, verbose)).transpose()?;
        Ok(Self { config, chunks, verbose, snapshot })
    }

    pub(super) fn for_each_collection(
        &self,
        database: &str,
        mut visit: impl FnMut(&Object<'js>) -> Result<()>,
    ) -> Result<()> {
        if let Some(snapshot) = &self.snapshot {
            for entry in snapshot.collections.get(database).into_iter().flatten() {
                visit(entry)?;
            }
        } else {
            for entry in collections_for_database(self.config, database)?.iter::<Object>() {
                visit(&entry?)?;
            }
        }
        Ok(())
    }

    pub(super) fn with_details<T>(
        &self,
        entry: &Object<'js>,
        render: impl FnOnce(&Chunks<'js>, &[Object<'js>]) -> Result<T>,
    ) -> Result<T> {
        if let Some(snapshot) = &self.snapshot {
            let namespace: String = entry.get("_id")?;
            if let Some(key) = snapshot.keys.get(&namespace) {
                let empty = Chunks::default();
                let chunks = snapshot.chunks.get(key).unwrap_or(&empty);
                let tags = snapshot.tags.get(&namespace).map_or_default(Vec::as_slice);
                return render(chunks, tags);
            }
        }
        let (chunks, tags) = read_collection(self.config, self.chunks, entry, self.verbose)?;
        render(&chunks, &tags)
    }
}

fn read_collection<'js>(
    config: &Database<'js>,
    chunks: &Collection<'js>,
    entry: &Object<'js>,
    verbose: bool,
) -> Result<(Chunks<'js>, Vec<Object<'js>>)> {
    let ctx = config.ctx();
    let namespace: Value = entry.get("_id")?;
    let filter = crate::sharding::chunk_filter(entry, || Ok(namespace.clone()))?;
    let query = Conv::new(ctx)?.to_document(filter.as_value())?;
    let counts = aggregate(
        chunks,
        vec![
            doc! { "$match": query },
            doc! { "$group": { "_id": "$shard", "cnt": { "$sum": 1 } } },
            doc! { "$project": { "_id": 0, "shard": "$_id", "nChunks": "$cnt" } },
            doc! { "$sort": { "shard": 1 } },
        ],
    )?;
    let counts = counts.iter::<Object>().collect::<Result<Vec<_>>>()?;
    let mut total = 0.0;
    for shard in &counts {
        total += shard.get::<_, Coerced<f64>>("nChunks")?.0;
    }
    let details = if super::show_chunk_details(total, verbose) {
        let cursor = sort(find(chunks, (filter.clone(),))?, doc! { "min": 1 })?;
        call::<Array>(&cursor, "toArray", ())?.iter::<Object>().collect::<Result<Vec<_>>>()?
    } else {
        Vec::new()
    };
    let tag_filter =
        if filter.get::<_, Value>("uuid")?.is_undefined() { filter } else { object!(ctx; "ns" => namespace) };
    let tags = config.collection("tags")?;
    let cursor = sort(find(&tags, (tag_filter,))?, doc! { "min": 1 })?;
    let tags = call::<Array>(&cursor, "toArray", ())?.iter::<Object>().collect::<Result<Vec<_>>>()?;
    Ok((Chunks { counts, total, details }, tags))
}

#[cfg(test)]
mod tests {
    use mongodb::bson::spec::BinarySubtype;

    use super::*;
    use crate::handles::Mongo;

    #[test]
    fn groups_namespace_and_uuid_chunks_without_reading_hidden_ranges() {
        let engine = crate::engine::Engine::new().unwrap();
        engine
            .context()
            .with(|ctx| -> Result<()> {
                let source = Mongo::sample(&ctx)?.database("config")?.collection("chunks")?;
                let entries: Object = ctx.eval(
                    r#"
                (() => {
                    const uuid = UUID("00000000-0000-0000-0000-000000000001");
                    const modern = {_id: "test.modern", timestamp: Timestamp({t: 1, i: 1}), uuid};
                    const legacy = {_id: "test.legacy"};
                    const replies = {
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
                    return {modern, legacy, replies};
                })()
            "#,
                )?;
                crate::js::assign(&ctx, (source.clone(), entries.get::<_, Object>("replies")?))?;
                let modern = ChunkKey::for_entry(&entries.get("modern")?, "test.modern")?.unwrap();
                let legacy = ChunkKey::for_entry(&entries.get("legacy")?, "test.legacy")?.unwrap();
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
