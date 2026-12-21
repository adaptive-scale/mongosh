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
]) {
  try {
    print(label, check().toArray().length);
  } catch (error) {
    print(label, error.name, error.code);
  }
}
###
if (db.hello().msg !== "isdbgrid") throw new Error("This case requires mongos");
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
db.adminCommand({moveChunk: "__DB__.c", find: {_id: 1}, to: destination, _waitForDelete: true});
print("all ids", d.c.find().sort({_id: 1}).toArray().map(doc => doc._id));
const distribution = d.c.getShardDistribution();
print("result type", distribution.constructor.name);
const entries = Object.entries(distribution.value ?? distribution);
for (const shard of [source, destination]) {
  const match = entries.find(([key]) => key.startsWith("Shard " + shard + " at"));
  const value = match?.[1];
  print(shard === source ? "source" : "destination", String(value?.docs), String(value?.chunks), String(value?.data));
}
