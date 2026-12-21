// parity: serial
if (db.hello().msg !== "isdbgrid") throw new Error("This case requires mongos");
const d = db.getSiblingDB("__DB__");
d.c.insertOne({_id: 1});
const session = d.getMongo().startSession();
try {
  for (const [label, owner] of [["Mongo", d.getMongo()], ["Session", session]]) {
    print(label, typeof owner.bulkWrite);
    try {
      const result = owner.bulkWrite([{insertOne: {namespace: "__DB__.c", document: {_id: 2}}}]);
      print("inserted", result.insertedCount);
    } catch (error) {
      print(error.name, String(error.code), String(error.cause?.name), String(error.cause?.code));
    }
  }
} finally {
  session.endSession();
}
print("stored ids", d.c.find().sort({_id: 1}).toArray().map(doc => doc._id));
###
(async () => {
  if (db.hello().msg !== "isdbgrid") throw new Error("This case requires mongos");
  const d = db.getSiblingDB("__DB__");
  const [source, destination] = db.adminCommand({listShards: 1}).shards.map(shard => shard._id).sort();
  if (!destination) throw new Error("This case requires two shards");
  sh.enableSharding(d.getName(), source);
  const filter = [{$match: {operationType: "insert", "ns.coll": "c", "documentKey._id": 1}}];
  d.createCollection("c");
  sh.shardCollection(d.c.getFullName(), {_id: 1});
  sh.disableBalancing(d.c.getFullName());
  sh.splitAt(d.c.getFullName(), {_id: 1});
  d.adminCommand({moveChunk: d.c.getFullName(), find: {_id: 1}, to: destination, _waitForDelete: true});
  const origin = d.runCommand({insert: "c", documents: [{_id: 0}], writeConcern: {w: "majority"}}).operationTime;
  const options = {maxAwaitTimeMS: 100, startAtOperationTime: origin};
  const collection = d.c.watch(filter, options);
  const database = d.watch(filter, options);
  try {
    print("before insert", await collection.tryNext(), await database.tryNext());
    d.c.insertOne({_id: 1, value: "sharded watch"}, {writeConcern: {w: "majority"}});
    // Advance the other shard's change-stream watermark with an excluded write.
    d.c.insertOne({_id: -1}, {writeConcern: {w: "majority"}});
    for (const [label, stream] of [["collection", collection], ["database", database]]) {
      let event;
      // An idle shard can delay the merge until its periodic no-op advances the watermark.
      const deadline = Date.now() + 15000;
      for (let attempt = 0; attempt < 300 && Date.now() < deadline; attempt++) {
        const received = await stream.tryNext();
        if (received?.operationType === "insert") {
          event = received;
          break;
        }
        await sleep(50);
      }
      print(label, event?.operationType, event?.documentKey?._id, event?.fullDocument?.value);
    }
  } finally {
    await collection.close();
    await database.close();
  }
})()
###
if (db.hello().msg !== "isdbgrid") throw new Error("This case requires mongos");
const d = db.getSiblingDB("__DB__");
const [source, destination] = db.adminCommand({listShards: 1}).shards.map(shard => shard._id).sort();
if (!destination) throw new Error("This case requires two shards");
sh.enableSharding("__DB__", source);
sh.shardCollection("__DB__.c", {_id: 1});
sh.disableBalancing("__DB__.c");
sh.splitAt("__DB__.c", {_id: 0});
db.adminCommand({moveChunk: "__DB__.c", find: {_id: 1}, to: destination, _waitForDelete: true});
const session = db.getMongo().startSession();
const c = session.getDatabase("__DB__").c;
const ids = () => d.c.find().sort({_id: 1}).toArray().map(doc => doc._id);
try {
  session.startTransaction({writeConcern: {w: "majority"}});
  c.insertOne({_id: -1});
  c.insertOne({_id: 1});
  print("before commit", ids());
  session.commitTransaction();
  print("after commit", ids());
  session.startTransaction();
  c.insertOne({_id: -2});
  c.insertOne({_id: 2});
  session.abortTransaction();
  print("after abort", ids());
} finally {
  session.endSession();
}
