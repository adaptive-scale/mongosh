const m = db.getMongo();
const s = m.startSession();
const ns = "__DB__.c";
const insert = {namespace: ns, name: "insertOne", document: {_id: 1}};
print("arity", m.bulkWrite.length, s.bulkWrite.length);
try {
  for (const [label, args] of [
    ["omitted", []],
    ["null", [null]],
    ["empty", [[]]],
    ["null model", [[null]]],
    ["missing document", [[{namespace: ns, name: "insertOne"}]]],
    ["missing namespace", [[{name: "insertOne", document: {_id: 2}}]]],
    ["missing filter", [[{namespace: ns, name: "deleteOne"}]]],
    ["non-atomic update", [[{namespace: ns, name: "updateOne", filter: {}, update: {x: 1}}]]],
    ["atomic replacement", [[{namespace: ns, name: "replaceOne", filter: {}, replacement: {$set: {x: 1}}}]]],
    ["ordered unacknowledged", [[insert], {writeConcern: {w: 0}}]],
    ["verbose unacknowledged", [[insert], {ordered: false, verboseResults: true, writeConcern: {w: 0}}]],
  ]) {
    for (const [owner, client] of [["Mongo", m], ["Session", s]]) {
      try {
        client.bulkWrite(...args);
        print(owner, label, "accepted");
      } catch (error) {
        print(owner, label, error.name, error.message, String(error.cause?.name), String(error.cause?.code));
      }
    }
  }
  print("empty array-like", m.bulkWrite({}).insertedCount);
} finally {
  s.endSession();
}
try {
  s.bulkWrite([insert]);
} catch (error) {
  print("ended", error.name, error.message);
}
print("stored", db.getSiblingDB("__DB__").c.countDocuments());
###
const mongo = db.getMongo();
const d = db.getSiblingDB("__DB__");
const a = "__DB__.first";
const b = "__DB__.second";
const models = [
  {namespace: a, name: "insertOne", document: {_id: 1, n: 1}},
  {namespace: b, name: "insertOne", document: {_id: 2, n: 2}},
  {namespace: b, name: "insertOne", document: {_id: 3, n: 3}},
  {namespace: a, name: "updateOne", filter: {_id: 1}, update: [{$set: {n: 4}}]},
  {namespace: b, name: "updateMany", filter: {}, update: {$inc: {n: 1}}},
  {namespace: a, name: "replaceOne", filter: {_id: 1}, replacement: {n: 5}},
  {namespace: b, name: "deleteOne", filter: {_id: 2}},
  {namespace: b, name: "deleteMany", filter: {n: {$gte: 4}}},
];
const result = mongo.bulkWrite(models, {verboseResults: true});
print("summary", [result.acknowledged, result.insertedCount, result.matchedCount, result.modifiedCount, result.deletedCount, result.upsertedCount]);
print("insert results", Array.from(result.insertResults));
print("update results", Array.from(result.updateResults));
print("delete results", Array.from(result.deleteResults));
print("stored", d.first.find().sort({_id: 1}).toArray(), d.second.find().sort({_id: 1}).toArray());
###
const d = db.getSiblingDB("__DB__");
const s = db.getMongo().startSession();
const ns = "__DB__.c";
d.createCollection("c");
try {
  s.startTransaction();
  const result = s.bulkWrite([{namespace: ns, name: "insertOne", document: {_id: 1}}], {writeConcern: {w: 1}});
  print("inserted", result.insertedCount, "visible before commit", d.c.countDocuments());
  s.commitTransaction();
  s.startTransaction();
  s.bulkWrite([{namespace: ns, name: "insertOne", document: {_id: 2}}]);
  s.abortTransaction();
  print("stored after commit and abort", d.c.find().sort({_id: 1}).toArray().map(doc => doc._id));
} finally {
  s.endSession();
}
###
const d = db.getSiblingDB("__DB__");
const ns = "__DB__.c";
const insert = id => ({namespace: ns, name: "insertOne", document: {_id: id}});
d.c.insertOne({_id: 1});
for (const ordered of [true, false]) {
  const offset = ordered ? 10 : 20;
  try {
    db.getMongo().bulkWrite([insert(offset), insert(1), insert(offset + 1)], {ordered, verboseResults: true});
    print("accepted", ordered);
  } catch (error) {
    print(ordered, error.name, error.message, error.partialResult.insertedCount);
    print("write errors", Array.from(error.writeErrors, ([index, item]) => [index, item.code]));
    print("partial results", Array.from(error.partialResult.insertResults));
  }
}
print("stored", d.c.find().sort({_id: 1}).toArray().map(doc => doc._id));
###
const d = db.getSiblingDB("__DB__");
const ns = "__DB__.c";
const docs = Array.from({length: 120}, (_, i) => ({namespace: ns, name: "insertOne", document: {_id: i}}));
const result = db.getMongo().bulkWrite(docs, {verboseResults: true});
print("results", result.insertedCount, result.insertResults.size, result.insertResults.get(119).insertedId);
print("stored", d.c.countDocuments());
###
const d = db.getSiblingDB("__DB__");
const ns = "__DB__.c";
const payload = "x".repeat(6 * 1024 * 1024);
const insert = id => ({namespace: ns, name: "insertOne", document: {_id: id, payload}});
d.c.insertOne({_id: 1});
try {
  db.getMongo().bulkWrite([insert(2), insert(3), insert(1), insert(4)], {ordered: false, verboseResults: true});
  print("accepted");
} catch (error) {
  print(error.name, error.partialResult.insertedCount);
  print("insert indexes", Array.from(error.partialResult.insertResults.keys()));
  print("error indexes", Array.from(error.writeErrors.keys()));
}
print("stored", d.c.countDocuments());
