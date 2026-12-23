//! Logs the calls of shell methods that a script or the user makes.

use std::cell::Cell;

use rquickjs::{
    function::{IntoJsFunc, ParamRequirement, Params},
    object::Filter,
    CatchResultExt, Ctx, Object, Result, Value,
};
use serde_json::{json, Map, Value as Json};

use super::{is_open, write_event, Event};
use crate::{
    handles::{Collection, Database, Mongo},
    js::{json_string, properties::own_property},
    repl::{is_sensitive, redact},
};

/// The calls that mongosh logs, with the names it gives the arguments. An underscore
/// is an argument that is left out, such as a document to insert.
const CALLS: &[(&str, &[(&str, &str)])] = &[
    (
        "Database",
        &[
            ("adminCommand", "cmd"),
            ("aggregate", "pipeline options"),
            ("auth", ""),
            ("changeUserPassword", ""),
            ("checkMetadataConsistency", "options"),
            ("commandHelp", "name"),
            ("createCollection", "name options"),
            ("createEncryptedCollection", "name options"),
            ("createRole", ""),
            ("createUser", ""),
            ("createView", "name source pipeline options"),
            ("currentOp", "opts"),
            ("dropAllRoles", ""),
            ("dropAllUsers", ""),
            ("dropDatabase", ""),
            ("dropRole", ""),
            ("dropUser", ""),
            ("fsyncLock", ""),
            ("fsyncUnlock", ""),
            ("getCollection", "coll"),
            ("getCollectionInfos", "filter options"),
            ("getCollectionNames", ""),
            ("getLastError", "w wTimeout"),
            ("getLastErrorObj", "w wTimeout j"),
            ("getLogComponents", ""),
            ("getProfilingStatus", ""),
            ("getRole", "rolename"),
            ("getRoles", "options"),
            ("getSiblingDB", "db"),
            ("getUser", "username"),
            ("getUsers", "options"),
            ("grantPrivilegesToRole", ""),
            ("grantRolesToRole", ""),
            ("grantRolesToUser", ""),
            ("hello", ""),
            ("hostInfo", ""),
            ("isMaster", ""),
            ("killOp", "opId"),
            ("listCommands", ""),
            ("logout", ""),
            ("printCollectionStats", "scale"),
            ("printShardingStatus", "verbose"),
            ("revokePrivilegesFromRole", ""),
            ("revokeRolesFromRole", ""),
            ("revokeRolesFromUser", ""),
            ("rotateCertificates", "message"),
            ("runCommand", "cmd options"),
            ("serverBits", ""),
            ("serverBuildInfo", ""),
            ("serverCmdLineOpts", ""),
            ("serverStatus", "options"),
            ("setLogLevel", "logLevel component"),
            ("setProfilingLevel", "level opts"),
            ("shutdownServer", "opts"),
            ("sql", "sqlString options"),
            ("stats", "scale"),
            ("updateRole", ""),
            ("updateUser", ""),
            ("version", ""),
            ("watch", "pipeline options"),
        ],
    ),
    (
        "Collection",
        &[
            ("aggregate", "pipeline options"),
            ("analyzeShardKey", "key"),
            ("bulkWrite", "_ options"),
            ("checkMetadataConsistency", "options"),
            ("compactStructuredEncryptionData", ""),
            ("configureQueryAnalyzer", "options"),
            ("convertToCapped", "size"),
            ("count", "query options"),
            ("countDocuments", "query options"),
            ("createIndex", "keys options"),
            ("createIndexes", "specs options"),
            ("createSearchIndex", "name type definition"),
            ("createSearchIndexes", "specs"),
            ("dataSize", ""),
            ("deleteMany", "filter options"),
            ("deleteOne", "filter options"),
            ("distinct", "field query options"),
            ("drop", ""),
            ("dropIndex", "index"),
            ("dropIndexes", "indexes"),
            ("dropSearchIndex", "indexName"),
            ("ensureIndex", "keys options"),
            ("estimatedDocumentCount", "options"),
            ("exists", ""),
            ("explain", "verbosity"),
            ("find", "query projection options"),
            ("findAndModify", ""),
            ("findOne", "query projection options"),
            ("findOneAndDelete", "filter options"),
            ("findOneAndReplace", "filter _ options"),
            ("findOneAndUpdate", "filter _ options"),
            ("getDB", ""),
            ("getFullName", ""),
            ("getIndexKeys", ""),
            ("getIndexSpecs", ""),
            ("getIndexes", ""),
            ("getIndices", ""),
            ("getMongo", ""),
            ("getName", ""),
            ("getPlanCache", ""),
            ("getSearchIndexes", "indexName options"),
            ("getShardDistribution", ""),
            ("getShardLocation", ""),
            ("getShardVersion", ""),
            ("hideIndex", ""),
            ("initializeOrderedBulkOp", ""),
            ("initializeUnorderedBulkOp", ""),
            ("insert", "_ options"),
            ("insertMany", "_ options"),
            ("insertOne", "_ options"),
            ("isCapped", ""),
            ("latencyStats", "options"),
            ("mapReduce", "map reduce out"),
            ("reIndex", ""),
            ("remove", "query options"),
            ("renameCollection", "newName dropTarget"),
            ("replaceOne", "filter _ options"),
            ("runCommand", "commandName"),
            ("stats", "options"),
            ("storageSize", ""),
            ("totalIndexSize", ""),
            ("totalSize", ""),
            ("unhideIndex", ""),
            ("update", "filter _ options"),
            ("updateMany", "filter _ options"),
            ("updateOne", "filter _ options"),
            ("updateSearchIndex", "indexName definition"),
            ("validate", "options"),
            ("watch", "pipeline options"),
        ],
    ),
    (
        "Explainable",
        &[
            ("aggregate", "pipeline options"),
            ("count", "query options"),
            ("distinct", "field query options"),
            ("find", "query projection"),
            ("findAndModify", ""),
            ("findOneAndDelete", "filter options"),
            ("findOneAndReplace", "filter _ options"),
            ("findOneAndUpdate", "filter _ options"),
            ("getCollection", ""),
            ("getVerbosity", ""),
            ("mapReduce", "map reduce optionsOrOutString"),
            ("remove", "query options"),
            ("setVerbosity", "verbosity"),
            ("update", "filter _ options"),
        ],
    ),
    ("Bulk", &[("execute", "writeConcern")]),
    (
        "Mongo",
        &[("bulkWrite", "_ options"), ("getDBNames", "options"), ("getDBs", "options"), ("watch", "pipeline options")],
    ),
    (
        "ReplicaSet",
        &[
            ("add", "hostport arb"),
            ("addArb", "hostname"),
            ("conf", ""),
            ("config", ""),
            ("freeze", "secs"),
            ("hello", ""),
            ("initiate", "config"),
            ("isMaster", ""),
            ("printReplicationInfo", ""),
            ("printSecondaryReplicationInfo", ""),
            ("reconfig", "config options"),
            ("reconfigForPSASet", "newMemberIndex config options"),
            ("remove", "hostname"),
            ("status", ""),
            ("stepDown", "stepdownSecs catchUpSecs"),
            ("syncFrom", "host"),
        ],
    ),
    (
        "Shard",
        &[
            ("abortMoveCollection", "ns"),
            ("abortReshardCollection", "namespace"),
            ("abortUnshardCollection", "ns"),
            ("addShard", "url"),
            ("addShardTag", "shard tag"),
            ("addShardToZone", "shard zone"),
            ("addTagRange", "namespace min max zone"),
            ("balancerCollectionStatus", "ns"),
            ("checkMetadataConsistency", "options"),
            ("commitReshardCollection", "namespace"),
            ("disableAutoMerger", "ns"),
            ("disableAutoSplit", ""),
            ("disableBalancing", "ns"),
            ("enableAutoMerger", "ns"),
            ("enableAutoSplit", ""),
            ("enableBalancing", "ns"),
            ("enableSharding", "database primaryShard"),
            ("getBalancerState", ""),
            ("getShardedDataDistribution", ""),
            ("getTransitionToDedicatedConfigServerStatus", ""),
            ("isAutoMergerEnabled", ""),
            ("isBalancerRunning", ""),
            ("isConfigShardEnabled", ""),
            ("listShards", "filter"),
            ("moveChunk", "ns query destination"),
            ("moveCollection", "ns toShard"),
            ("moveRange", "ns toShard min max"),
            ("removeRangeFromZone", "ns min max"),
            ("removeShardFromZone", "shard zone"),
            ("removeShardTag", "shard tag"),
            ("removeTagRange", "ns min max"),
            ("reshardCollection", "namespace key unique options"),
            ("setBalancerState", "state"),
            ("shardAndDistributeCollection", "ns key unique options"),
            ("shardCollection", "namespace key unique options"),
            ("shardDrainingStatus", "shardId"),
            ("splitAt", "ns query"),
            ("splitFind", "ns query"),
            ("startAutoMerger", ""),
            ("startBalancer", "timeout"),
            ("stopAutoMerger", ""),
            ("stopBalancer", "timeout"),
            ("unshardCollection", "ns toShard"),
            ("updateZoneKeyRange", "namespace min max zone"),
        ],
    ),
];

/// MongoDB does not accept documents that are nested more deeply.
const MAX_DEPTH: usize = 100;

thread_local! {
    /// Whether a method that logs its calls is running.
    static IN_CALL: Cell<bool> = const { Cell::new(false) };
}

/// A method that logs its calls, if mongosh logs a method of that name.
pub(crate) struct Logged<F> {
    name: Option<&'static str>,
    function: F,
}

impl<F> Logged<F> {
    pub(crate) fn new(name: &str, function: F) -> Self {
        let mut names = CALLS.iter().flat_map(|(_, methods)| methods.iter().map(|(name, _)| *name));
        Self { name: names.find(|logged| *logged == name), function }
    }
}

impl<'js, P, F: IntoJsFunc<'js, P>> IntoJsFunc<'js, P> for Logged<F> {
    fn param_requirements() -> ParamRequirement {
        F::param_requirements()
    }

    fn call(&self, params: Params<'_, 'js>) -> Result<Value<'js>> {
        // The shell calls its own methods too: in other methods, and without any script.
        let made_by_script = || is_open() && !IN_CALL.get() && params.ctx().script_or_module_name(0).is_some();
        let Some(name) = self.name.filter(|_| made_by_script()) else { return self.function.call(params) };
        let arguments = (0..params.len()).filter_map(|index| params.arg(index)).collect();
        // A value that cannot be described must not stop the call.
        let _ = log(params.ctx(), name, params.this(), arguments).catch(params.ctx());
        IN_CALL.set(true);
        let result = self.function.call(params);
        IN_CALL.set(false);
        result
    }
}

fn log<'js>(ctx: &Ctx<'js>, method: &str, receiver: Value<'js>, arguments: Vec<Value<'js>>) -> Result<()> {
    let class: Option<String> = crate::help::shell_type(&receiver)?.get()?;
    let class = class.unwrap_or_default();
    let methods = CALLS.iter().find(|(logged, _)| *logged == class).map(|(_, methods)| *methods);
    let Some((_, names)) = methods.and_then(|methods| methods.iter().find(|(logged, _)| *logged == method)) else {
        return Ok(());
    };
    let named = Object::new(ctx.clone())?;
    for (name, value) in names.split_whitespace().zip(arguments).filter(|(name, _)| *name != "_") {
        named.set(name, value)?;
    }
    let json = if is_plain(named.as_value(), 0)? { json_string(ctx, named.clone()).catch(ctx).ok() } else { None };
    let text = match json {
        Some(json) => json,
        None => {
            let shown: String = crate::inspect::function(ctx).call((named,))?;
            json!({ "_inspected": shown }).to_string()
        }
    };
    if is_sensitive(&text) {
        return Ok(());
    }

    let mut attributes = Map::from_iter([("method".to_owned(), json!(method)), ("class".to_owned(), json!(class))]);
    let collection = match class.as_str() {
        "Collection" => Collection::find(receiver.clone()),
        "Bulk" | "Explainable" => {
            receiver.as_object().map(|object| object.get("_collection")).transpose()?.and_then(Collection::find)
        }
        _ => None,
    };
    let database = collection.as_ref().map(Collection::database).or_else(|| Database::find(receiver.clone()));
    if let Some(database) = database {
        attributes.insert("db".to_owned(), json!(database.name()));
    }
    if let Some(collection) = collection {
        attributes.insert("coll".to_owned(), json!(collection.name()));
    }
    if let Some(mongo) = Mongo::find(receiver) {
        attributes.insert("uri".to_owned(), json!(mongo.uri()));
    }
    attributes.insert("arguments".to_owned(), serde_json::from_str(&text).unwrap_or_default());
    write_event(Event::ApiCall, Some(redacted(Json::Object(attributes)).to_string()));
    Ok(())
}

/// Whether a value can be written as JSON without running code of the script, such
/// as a getter, and without going around in circles.
fn is_plain(value: &Value<'_>, depth: usize) -> Result<bool> {
    let Some(object) = value.as_object() else { return Ok(true) };
    if value.is_proxy() || depth > MAX_DEPTH {
        return Ok(false);
    }
    for key in object.own_keys::<Value>(Filter::new().string().enum_only()) {
        let Some(property) = own_property(object, &key?)? else { continue };
        if property.getter.is_some() || !is_plain(&property.value, depth + 1)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Replace private values in every text.
fn redacted(value: Json) -> Json {
    match value {
        Json::String(text) => Json::String(redact(&text).into_owned()),
        Json::Array(items) => items.into_iter().map(redacted).collect(),
        Json::Object(fields) => fields.into_iter().map(|(name, value)| (name, redacted(value))).collect(),
        value => value,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{classes::ShellClass, engine::Engine};

    #[test]
    fn every_logged_method_exists() {
        Engine::new().unwrap().context().with(|ctx| {
            for (class, methods) in CALLS {
                let prototype = ShellClass::from_name(class).unwrap().prototype(&ctx).unwrap();
                for (method, _) in *methods {
                    assert!(prototype.get::<_, Value>(*method).unwrap().is_function(), "{class}.{method}");
                }
            }
        });
    }

    #[test]
    fn private_values_are_redacted_at_every_depth() {
        let value = json!({ "a": [{ "mail": "jane@example.com" }], "n": 1 });
        assert_eq!(redacted(value), json!({ "a": [{ "mail": "<email>" }], "n": 1 }));
    }
}
