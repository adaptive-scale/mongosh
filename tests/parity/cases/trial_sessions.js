const session = db.getMongo().startSession();
print("bulkWrite", typeof session.bulkWrite);
if (typeof session.bulkWrite === "function") {
  try {
    const result = session.bulkWrite([{insertOne: {namespace: "__DB__.c", document: {_id: 1}}}]);
    print("inserted", result.insertedCount);
  } catch (error) {
    print(error.name, error.cause?.name, error.cause?.code);
  }
}
session.endSession();
###
const d = db.getSiblingDB("__DB__");
const session = db.getMongo().startSession();
function finish(label, value) {
  print(label, value, d.first.countDocuments(), d.second.countDocuments());
  session.endSession();
}
async function checkRollback() {
  try {
    const value = await session.withTransaction(async function () {
      session.getDatabase("__DB__").first.insertOne({_id: 1});
      session.getDatabase("__DB__").second.insertOne({_id: 2});
      throw new Error("async rollback");
    });
    finish("resolved", value);
  } catch (error) {
    finish("rejected", error.message);
  }
}
checkRollback();
###
const d = db.getSiblingDB("__DB__");
const session = db.getMongo().startSession();
function finish(value) {
  print("result", value, "count", d.c.countDocuments());
  session.endSession();
}
async function checkCommit() {
  const result = session.withTransaction(async function () {
    session.getDatabase("__DB__").c.insertOne({_id: 1});
    return "committed";
  });
  print("returns promise", result instanceof Promise);
  finish(await result);
}
checkCommit();
###
const d = db.getSiblingDB("__DB__");
d.c.insertOne({_id: 1});
const session = db.getMongo().startSession();
const c = session.getDatabase("__DB__").c;
print("before", c.findOne()._id);
db.getMongo().setReadPref("primary");
print("ended", session.hasEnded());
try {
  print("after", c.findOne()._id);
} catch (error) {
  print("after", error.name);
}
session.endSession();
###
const session = db.getMongo().startSession({defaultTransactionOptions: {
  readConcern: {level: "snapshot"},
  writeConcern: {w: "majority"},
}});
print("defaultTransactionOptions", String(JSON.stringify(session.getOptions().defaultTransactionOptions)));
session.endSession();
###
const session = db.getMongo().startSession();
session.advanceOperationTime(Timestamp(10, 20));
const time = session.getOperationTime();
print("operation time", time.t, time.i);
for (const method of ["advanceOperationTime", "advanceClusterTime"]) {
  try {
    session[method]("x");
    print(method, "accepted");
  } catch (error) {
    print(method, error.name, String(error.code));
  }
}
session.endSession();
###
const session = db.getMongo().startSession();
session.startTransaction();
session.commitTransaction();
for (const method of ["commitTransaction", "abortTransaction"]) {
  try {
    session[method]();
    print(method, "accepted");
  } catch (error) {
    print(method, error.name, String(error.code));
  }
}
session.endSession();
###
const session = db.getMongo().startSession();
session.startTransaction({writeConcern: {w: 2, wtimeoutMS: 500}});
session.getDatabase("__DB__").c.insertOne({_id: 1});
try {
  session.commitTransaction();
  print("commit accepted");
} catch (error) {
  print(error.name, String(error.code), String(error.codeName));
}
print("count after commit", db.getSiblingDB("__DB__").c.countDocuments());
session.endSession();
###
const c = db.getSiblingDB("__DB__").c;
c.insertOne({_id: 1});
const stream = c.watch([], {maxAwaitTimeMS: 100});
try {
  print("before drop", stream.tryNext(), stream.isClosed());
  c.drop();
  const events = [];
  for (let i = 0; i < 30 && events.length < 2; i++) {
    const event = stream.tryNext();
    if (event) {
      events.push(event);
      print("event", event.operationType, stream.isClosed());
    }
  }
  print("invalidate token preserved", EJSON.stringify(stream.getResumeToken()) === EJSON.stringify(events[1]?._id));
  for (let i = 0; i < 2; i++) {
    try {
      print("after invalidate", stream.tryNext());
    } catch (error) {
      print("after invalidate", error.name, error.message);
    }
  }
} finally {
  stream.close();
}
###
const d = db.getSiblingDB("__DB__");
d.createCollection("c", {changeStreamPreAndPostImages: {enabled: true}});
d.c.insertOne({_id: 1, n: 1, remove: true});
const stream = d.c.watch([{$match: {operationType: "update"}}], {
  fullDocumentBeforeChange: "required",
  fullDocument: "required",
  maxAwaitTimeMS: 100,
});
print("before write", stream.tryNext());
d.c.insertOne({_id: 2});
d.c.updateOne({_id: 1}, {$inc: {n: 1}, $unset: {remove: ""}});
let event;
for (let i = 0; i < 30 && !event; i++) event = stream.tryNext();
print("event", event.operationType, event.documentKey._id);
print("before", event.fullDocumentBeforeChange);
print("after", event.fullDocument);
print("updated", event.updateDescription.updatedFields, "removed", event.updateDescription.removedFields);
stream.close();
###
const c = db.getSiblingDB("__DB__").c;
c.insertOne({_id: 1});
const stream = c.watch();
for (const [method, args] of [["maxTimeMS", [100]], ["batchSize", [2]], ["toArray", []]]) {
  try {
    stream[method](...args);
    print(method, "accepted");
  } catch (error) {
    print(method, error.name, error.code, error.message);
  }
}
stream.close();
