if (db.hello().msg !== "isdbgrid") throw new Error("This case requires mongos");
const d = db.getSiblingDB("__DB__");
const namespace = d.c.getFullName();
sh.shardCollection(namespace, {_id: 1});
d.c.insertMany([{_id: -1}, {_id: 1}]);
try {
    print(sh.splitAt(namespace, {wrong: 0}).ok);
} catch (error) {
    print(error.name, error.code, error.message);
    print("server reply", "code" in error, error.errorResponse?.errmsg === error.message);
}
const config = db.getSiblingDB("config");
const {uuid} = config.collections.findOne({_id: namespace});
print("chunks after rejection", config.chunks.countDocuments({uuid}));
print("valid split", sh.splitAt(namespace, {_id: 0}).ok);
print("chunks after split", config.chunks.countDocuments({uuid}));
###
if (db.hello().msg !== "isdbgrid") throw new Error("This case requires mongos");
const d = db.getSiblingDB("__DB__");
d.c.insertOne({_id: 1});
const {primary} = db.getSiblingDB("config").databases.findOne({_id: d.getName()});
const location = d.c.getShardLocation();
print("unsharded location", location.sharded, location.shards.length, location.shards[0] === primary);
try {
    print(d.missing.getShardLocation());
} catch (error) {
    print(error.name, error.code, error.message);
}
try {
    const distribution = d.c.getShardDistribution();
    print("distribution returned", typeof distribution);
} catch (error) {
    print(error.name, error.code, error.message);
}
print(d.c.findOne());
###
if (db.hello().msg !== "isdbgrid") throw new Error("This case requires mongos");
const d = db.getSiblingDB("__DB__");
const namespace = d.c.getFullName();
const [shard] = db.adminCommand({listShards: 1}).shards.map(entry => entry._id).sort();
sh.shardCollection(namespace, {_id: 1});
d.c.insertOne({_id: 1});
try {
    print(sh.moveRange(namespace, {_id: MinKey()}, {_id: MaxKey()}, shard).ok);
} catch (error) {
    print(error.name, error.code, String(error.codeName), error.message);
}
print(d.c.findOne());
###
if (db.hello().msg !== "isdbgrid") throw new Error("This case requires mongos");
const namespace = "__DB__.c";
const zone = "__DB__";
const [shard] = db.adminCommand({listShards: 1}).shards.map(entry => entry._id).sort();
const config = db.getSiblingDB("config");
sh.shardCollection(namespace, {_id: 1});
sh.disableBalancing(namespace);
sh.addShardToZone(shard, zone);
try {
    sh.updateZoneKeyRange(namespace, {_id: 0}, {_id: 100}, zone);
    print(config.tags.find({ns: namespace}, {_id: 0, tag: 1, min: 1, max: 1}).toArray()
        .map(row => [row.tag, row.min._id, row.max._id]));
    sh.removeRangeFromZone(namespace, {_id: 0}, {_id: 100});
    print("remaining zones", config.tags.countDocuments({ns: namespace}));
} finally {
    void sh.removeShardFromZone(shard, zone);
}
