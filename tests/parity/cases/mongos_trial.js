// parity: serial
if (db.hello().msg !== "isdbgrid") throw new Error("This case requires mongos");
const shardIds = list => list.map(shard => shard._id).sort();
const shards = shardIds(sh.listShards());
print("two or more shards", shards.length >= 2);
print("filter ignored", JSON.stringify(shardIds(sh.listShards({_id: "__DB__"}))) === JSON.stringify(shards));
###
if (db.hello().msg !== "isdbgrid") throw new Error("This case requires mongos");
const d = db.getSiblingDB("__DB__");
d.c.insertOne({_id: 1});
for (const [label, check] of [
  ["all", () => sh.checkMetadataConsistency()],
  ["database", () => sh.checkMetadataConsistency("__DB__")],
  ["collection", () => sh.checkMetadataConsistency("__DB__", "c")],
  ["ignored cluster options", () => sh.checkMetadataConsistency({checkIndexes: "invalid"})],
  ["database helper", () => d.checkMetadataConsistency({checkIndexes: false})],
  ["collection helper", () => d.c.checkMetadataConsistency({checkIndexes: false})],
  ["database options reach server", () => d.checkMetadataConsistency({checkIndexes: "invalid"})],
  ["collection options reach server", () => d.c.checkMetadataConsistency({checkIndexes: "invalid"})],
  ["string is spread into command", () => d.checkMetadataConsistency("c")],
]) {
  try {
    const cursor = check();
    print(label, "cursor");
    print(label, cursor.toArray().length);
  } catch (error) {
    print(label, error.name, error.code);
  }
}
###
if (db.hello().msg !== "isdbgrid") throw new Error("This case requires mongos");
sh.startAutoMerger();
const status = sh.status();
const value = status.value ?? status;
print("automerge", Object.hasOwn(value, "automerge"));
print("shardedDataDistribution", Object.hasOwn(value, "shardedDataDistribution"));
###
if (db.hello().msg !== "isdbgrid") throw new Error("This case requires mongos");
const d = db.getSiblingDB("__DB__");
const response = db.adminCommand({listShards: 1});
const [source, destination] = response.shards.map(shard => shard._id).sort();
if (!destination) throw new Error("This case requires two shards");
sh.enableSharding("__DB__", source);
sh.shardCollection("__DB__.c", {_id: 1});
d.c.insertMany([
  {_id: -2, value: "left"},
  {_id: -1, value: "left"},
  {_id: 1, value: "right"},
]);
sh.disableBalancing("__DB__.c");
sh.splitAt("__DB__.c", {_id: 0});
const rowFor = (distribution, shard) => Object.entries(distribution.value)
  .find(([heading]) => heading.startsWith("Shard " + shard + " at "))[1];
const before = rowFor(d.c.getShardDistribution(), source);
print("before move", before.docs, before.chunks, before.data);
db.adminCommand({moveChunk: "__DB__.c", find: {_id: 1}, to: destination, _waitForDelete: true});
print("all ids", d.c.find().sort({_id: 1}).toArray().map(doc => doc._id));
const location = d.c.getShardLocation();
print("sharded location", location.sharded, [source, destination].every(shard => location.shards.includes(shard)));
const distribution = d.c.getShardDistribution();
print("result type", distribution.constructor.name, distribution.type);
// Normalize topology-specific names while exercising the shell's result formatter.
const totals = distribution.value.Totals;
distribution.value = {
  "Shard source": rowFor(distribution, source),
  "Shard destination": rowFor(distribution, destination),
  Totals: {
    data: totals.data, docs: totals.docs, chunks: totals.chunks,
    "Shard source": totals["Shard " + source],
    "Shard destination": totals["Shard " + destination],
  },
};
print(distribution);
###
if (db.hello().msg !== "isdbgrid") throw new Error("This case requires mongos");
const d = db.getSiblingDB("__DB__");
d.createCollection("ts", {timeseries: {timeField: "at", metaField: "sensor"}});
sh.shardCollection(d.ts.getFullName(), {sensor: 1});
d.ts.insertOne({at: ISODate("2000-01-01T00:00:00Z"), sensor: 1, value: 8});
const distribution = d.ts.getShardDistribution();
print("time series distribution", distribution.type, distribution.value.Totals.chunks, distribution.value.Totals.docs);
###
const d = db.getSiblingDB("__DB__");
sh.startAutoMerger();
sh.shardCollection(d.c.getFullName(), {_id: 1});
d.c.insertOne({_id: 1});
const first = sh.getShardedDataDistribution().toArray().find(row => row.ns === d.c.getFullName());
const status = sh.status().value;
const second = status.shardedDataDistribution.find(row => row.ns === d.c.getFullName());
print("distribution", first.shards[0].numOwnedDocuments, second.shards[0].numOwnedDocuments);
print("automerge setting", ["yes", "no"].includes(status.automerge["Currently enabled"]));
for (const opts of [null, {unexpected: true}]) {
  try {
    sh.getShardedDataDistribution(opts);
    print("returned cursor");
  } catch (error) {
    print("failed before returning", error.name, error.code);
  }
}
