const c = db.getSiblingDB("__DB__").c;
c.insertOne({_id: 1, hits: 0});
for (const explain of [true, false, {verbosity: "queryPlanner"}]) {
  const options = {explain};
  const distinct = c.distinct("hits", {}, options);
  print("count/distinct", c.countDocuments({hits: 0}, options),
    !!distinct.queryPlanner, !!distinct.executionStats);
  const updated = c.updateOne({_id: 1}, {$inc: {hits: 1}}, options);
  const deleted = c.deleteMany({_id: 1}, options);
  const modified = c.findOneAndDelete({_id: 1}, options);
  print("writes", !!updated.queryPlanner, !!deleted.queryPlanner, !!modified?.queryPlanner,
    updated.acknowledged, deleted.deletedCount, modified === undefined);
}
const del = c.deleteMany({_id: 1}, {explain: true, ordered: false, comment: "explain-only"}).command;
const mod = c.findOneAndReplace({_id: 1}, {hits: 9}, {
  explain: true, projection: {hits: 1}, returnDocument: "after",
}).command;
print("delete command", del.ordered, del.comment, del.$db);
print("modify command", mod.remove, mod.upsert, mod.new, mod.fields);
print(c.findOne({_id: 1}));
void 0;
###
const d = db.getSiblingDB("__DB__");
for (const method of ["initializeOrderedBulkOp", "initializeUnorderedBulkOp"]) {
  const c = d.getCollection(method);
  const bulk = c[method]();
  bulk.insert({_id: 1, v: 0});
  bulk.find({_id: 1}).updateOne({$inc: {v: 1}});
  bulk.insert({_id: 2});
  print(method, bulk.toJSON().nBatches);
  print("inserted IDs", JSON.stringify(bulk.execute().insertedIds));
  print("after execute", bulk.toJSON().nBatches);
  print("operations", JSON.stringify(bulk.getOperations()));
  print(c.find().sort({_id: 1}).toArray());
}
const mixed = d.mixed.initializeUnorderedBulkOp();
mixed.find({_id: 1}).updateOne({$set: {v: 1}});
mixed.insert({_id: 2});
mixed.find({_id: 1}).deleteOne();
mixed.execute();
print("mixed order", mixed.getOperations().map(batch => [batch.batchType, batch.originalZeroIndex]));
void 0;
###
const c = db.getSiblingDB("__DB__").c;
const writeConcern = {w: 2};
try {
  c.bulkWrite([
    {insertOne: {document: {_id: 1}}},
    {updateOne: {filter: {_id: 1}, update: {$set: {continued: true}}}},
  ], {writeConcern});
} catch (error) {
  print(error.name, error.code, error.codeName, Object.keys(error.errorResponse).sort());
  print(error.writeErrors.length, error.result.insertedCount, error.result.result.writeConcernErrors.length,
    error.result.getWriteConcernError().code);
}
try {
  c.insertOne({_id: 2}, {writeConcern});
} catch (error) {
  print(error.name, error.code, error.codeName, error.ok, error.n,
    error.errorResponse.errmsg === error.message, error.writeConcernError.code, error.result.n);
}
try {
  c.findOneAndUpdate({_id: 2}, {$set: {wrote: true}}, {writeConcern});
} catch (error) {
  print(error.name, error.code, error.codeName, error.result.lastErrorObject.n);
}
print(c.find().sort({_id: 1}).toArray());
