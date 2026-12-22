const d = db.getSiblingDB("__DB__");
d.c.insertOne({_id: 0});
const session = d.getMongo().startSession();
const c = session.getDatabase("__DB__").c;
const ids = coll => coll.find().sort({_id: 1}).toArray().map(doc => doc._id);
session.startTransaction({readConcern: {level: "snapshot"}, writeConcern: {w: "majority"}});
c.insertOne({_id: 1});
print("inside", ids(c), "outside", ids(d.c));
d.c.insertOne({_id: 2});
print("snapshot", ids(c));
session.commitTransaction();
print("committed", ids(d.c));
session.endSession();
###
const d = db.getSiblingDB("__DB__");
const filter = [{$match: {"ns.db": "__DB__", operationType: "insert"}}];
let databaseStream, deploymentStream;
try {
  databaseStream = d.watch(filter, {maxAwaitTimeMS: 100});
  deploymentStream = d.getMongo().watch(filter, {maxAwaitTimeMS: 100});
  print("before", databaseStream.tryNext(), deploymentStream.tryNext());
  d.c.insertOne({_id: 1});
  for (const [scope, stream] of [["database", databaseStream], ["deployment", deploymentStream]]) {
    let event;
    for (let attempt = 0; attempt < 30 && !event; attempt++) event = stream.tryNext();
    print(scope, event?.operationType, event?.documentKey._id);
  }
} finally {
  if (databaseStream) databaseStream.close();
  if (deploymentStream) deploymentStream.close();
}
###
const c = db.getSiblingDB("__DB__").c;
c.insertOne({_id: 1, label: "sample"});
for (const [label, call] of [
  ["list search indexes", () => c.getSearchIndexes().toArray()],
  ["create named search index", () => c.createSearchIndex("test", {mappings: {dynamic: true}})],
  ["update search index", () => c.updateSearchIndex("test", {mappings: {dynamic: false}})],
  ["drop named search index", () => c.dropSearchIndex("test")],
]) {
  try {
    call();
    print(label, "accepted");
  } catch (error) {
    print(label, error.name, String(error.code));
  }
}
###
const c = db.getSiblingDB("__DB__").c;
c.insertOne({_id: 1, label: "sample"});
for (const [label, call] of [
  ["create definition-only search index", () => c.createSearchIndex({mappings: {dynamic: true}})],
  ["drop search index with no name", () => c.dropSearchIndex()],
]) {
  try {
    call();
    print(label, "accepted");
  } catch (error) {
    print(label, error.name, String(error.code));
  }
}
###
const d = db.getSiblingDB("__DB__");
try {
  const result = d.getMongo().bulkWrite([{insertOne: {namespace: "__DB__.c", document: {_id: 1}}}]);
  print("inserted", result.insertedCount);
} catch (error) {
  print(error.name, String(error.code), String(error.cause?.name), String(error.cause?.code));
}
print("stored", d.c.countDocuments());
###
const c = db.getSiblingDB("__DB__").c;
c.insertOne({_id: 1});
const mongo = db.getMongo();
for (const [label, tags, hedge] of [
  ["valid", [{}], {enabled: true}],
  ["nested hedge", [{}], {hedge: {enabled: true}}],
  ["hedge in tag position", {hedge: {enabled: true}}, undefined],
]) {
  try {
    mongo.setReadPref("primaryPreferred", tags, hedge);
    print(label, mongo.getReadPref().mode, c.findOne({_id: 1})._id);
  } catch (error) {
    print(label, error.name, String(error.code));
  } finally {
    mongo.setReadPref("primary");
  }
}
###
const c = db.getSiblingDB("__DB__").c;
c.insertOne({_id: 1});
for (const options of ["bad scale", null, false, undefined, 2, {scale: 2}]) {
  try {
    const result = c.stats(options);
    print("scale", result.scaleFactor, "count", result.count);
  } catch (error) {
    print(error.name, error.message);
  }
}
