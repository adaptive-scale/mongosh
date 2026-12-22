// The regular parity server is a replica set, so these exercise the error tier.
for (const [label, call] of [
  ["status", () => sh.status()],
  ["listShards", () => sh.listShards({_id: "__DB__"})],
  ["balancer", () => sh.getBalancerState()],
]) {
  try {
    call();
    print(label, "accepted");
  } catch (error) {
    print(label, error.name, error.code);
  }
}
###
const d = db.getSiblingDB("__DB__");
for (const [label, call] of [
  ["no arguments", () => sh.checkMetadataConsistency().toArray()],
  ["database", () => sh.checkMetadataConsistency("__DB__").toArray()],
  ["collection", () => sh.checkMetadataConsistency("__DB__", "c").toArray()],
  ["database method", () => d.checkMetadataConsistency().toArray()],
  ["collection method", () => d.c.checkMetadataConsistency().toArray()],
]) {
  try {
    print(label, call().length);
  } catch (error) {
    print(label, error.name, error.code, error.message);
  }
}
###
const d = db.getSiblingDB("__DB__");
for (const method of ["getShardLocation", "getShardDistribution"]) {
  try {
    const result = d.missing[method]();
    print(method, result?.constructor.name);
  } catch (error) {
    print(method, error.name, error.code);
  }
}
###
try {
  const cursor = sh.getShardedDataDistribution();
  print("cursor constructed");
  print(cursor.toArray().length);
} catch (error) {
  print(error.name, error.code);
}
###
for (const [label, call] of [
  ["enableSharding", () => sh.enableSharding("__DB__")],
  ["shardCollection", () => sh.shardCollection("__DB__.c", {_id: "hashed"})],
  ["addShardTag", () => sh.addShardTag("missing-shard", "__DB__")],
  ["removeShardTag", () => sh.removeShardTag("missing-shard", "__DB__")],
]) {
  try {
    call();
    print(label, "accepted");
  } catch (error) {
    print(label, error.name, error.code, error.message);
  }
}
###
print("listShards arity", sh.listShards.length);
print("reconfigForPSASet arity", rs.reconfigForPSASet.length);
