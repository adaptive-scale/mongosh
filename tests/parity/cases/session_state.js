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
    await new Promise(resolve => setTimeout(resolve, 1));
    return "committed";
  });
  print("returns promise", result instanceof Promise);
  finish(result);
}
checkCommit();
###
const d = db.getSiblingDB("__DB__");
d.c.insertOne({_id: 1});
const mongo = db.getMongo();
const session = mongo.startSession();
const idle = mongo.startSession();
const c = session.getDatabase("__DB__").c;
print("before", c.findOne()._id);
session.startTransaction();
c.insertOne({_id: 2});
try {
  mongo.setReadPref("invalid");
} catch (error) {
  print("invalid preference", error.name, session.hasEnded(), idle.hasEnded());
}
mongo.setReadPref("primary");
print("ended", session.hasEnded(), idle.hasEnded());
try {
  print("after", c.findOne()._id);
} catch (error) {
  print("after", error.name);
}
const replacement = mongo.startSession();
print("stored in new session", replacement.getDatabase("__DB__").c.find().sort({_id: 1}).toArray().map(doc => doc._id));
replacement.endSession();
session.endSession();
idle.endSession();
###
const mongo = db.getMongo();
const nested = mongo.startSession({defaultTransactionOptions: {writeConcern: {w: 0}}});
try {
  print("nested options", JSON.stringify(nested.getOptions()));
  nested.startTransaction();
  nested.abortTransaction();
  print("transaction without nested defaults", "accepted");
} finally {
  nested.endSession();
}
const input = {
  readConcern: {level: "snapshot"},
  writeConcern: {w: "majority"},
  readPreference: "primary",
  maxCommitTimeMS: 500,
  causalConsistency: false,
  snapshot: false,
  unrelated: true,
};
const session = mongo.startSession(input);
const options = session.getOptions();
print("options", JSON.stringify(options));
print("option identity", options === input, options === session.getOptions());
session.endSession();
try {
  mongo.startSession({causalConsistency: true, snapshot: true});
} catch (error) {
  print("conflicting options", error.name, error.message);
}
###
const session = db.getMongo().startSession();
session.advanceOperationTime(Timestamp(10, 20));
session.advanceOperationTime(Timestamp(10, 19));
const time = session.getOperationTime();
print("operation time", time.t, time.i);
const cluster = db.adminCommand({ping: 1}).$clusterTime;
session.advanceClusterTime(cluster);
const before = EJSON.stringify(session.getClusterTime());
for (const [label, method, value] of [
  ["operation string", "advanceOperationTime", "x"],
  ["operation null", "advanceOperationTime", null],
  ["operation plain object", "advanceOperationTime", {t: 100, i: 1}],
  ["cluster string", "advanceClusterTime", "x"],
  ["cluster null", "advanceClusterTime", null],
  ["cluster timestamp field", "advanceClusterTime", {clusterTime: "x", signature: cluster.signature}],
  ["cluster signature", "advanceClusterTime", {clusterTime: cluster.clusterTime}],
]) {
  try {
    session[method](value);
    print(label, "accepted");
  } catch (error) {
    print(label, error.name, error.message);
  }
}
print("operation time after errors", session.getOperationTime().t, session.getOperationTime().i);
print("cluster time accepted and preserved", before === EJSON.stringify(cluster), before === EJSON.stringify(session.getClusterTime()));
session.endSession();
###
const d = db.getSiblingDB("__DB__");
const session = d.getMongo().startSession();
const c = session.getDatabase("__DB__").c;
function callTransaction(label, method) {
  try {
    session[method]();
    print(label, "accepted");
  } catch (error) {
    print(label, error.name, error.message);
  }
}
callTransaction("before start", "commitTransaction");
session.startTransaction();
session.commitTransaction();
callTransaction("repeat empty commit", "commitTransaction");
callTransaction("abort after empty commit", "abortTransaction");
session.startTransaction();
c.insertOne({_id: 1});
session.commitTransaction();
callTransaction("repeat commit", "commitTransaction");
callTransaction("abort after commit", "abortTransaction");
print("stored", c.countDocuments());
callTransaction("commit after session read", "commitTransaction");
session.startTransaction();
session.abortTransaction();
callTransaction("repeat abort", "abortTransaction");
callTransaction("commit after abort", "commitTransaction");
session.endSession();
###
const session = db.getMongo().startSession();
session.startTransaction({writeConcern: {w: 50, wtimeoutMS: 500}});
session.getDatabase("__DB__").c.insertOne({_id: 1});
try {
  session.commitTransaction();
  print("commit accepted");
} catch (error) {
  print(error.name, error.code, error.codeName, error.message);
  print("server reply", error.result?.ok, error.result?.writeConcernError?.code, error.errorResponse?.code);
  print("requested concern", error.errInfo?.writeConcern?.w, error.errInfo?.writeConcern?.wtimeout);
}
print("count after commit", db.getSiblingDB("__DB__").c.countDocuments());
try {
  session.abortTransaction();
} catch (error) {
  print("abort after write concern error", error.name, error.message);
}
print("commit retry", String(session.commitTransaction()));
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
const d = db.getSiblingDB("__DB__");
const c = d.c;
c.insertOne({_id: 1});
d.setProfilingLevel(2);
const stream = c.watch([], {batchSize: 1, maxAwaitTimeMS: 100, comment: "change stream batch"});
function check(method, args) {
  try {
    stream[method](...args);
    print(method, "accepted");
  } catch (error) {
    print(method, error.name, error.code, error.message);
  }
}
for (const [method, args] of [
  ["maxTimeMS", [100]], ["maxTimeMS", ["invalid"]], ["batchSize", [2]],
  ["batchSize", []], ["batchSize", ["invalid"]], ["toArray", []], ["isExhausted", []],
]) check(method, args);
print("find-only modifiers", typeof stream.sort, typeof stream.limit, typeof stream.hint);
try {
  print("initial event", stream.tryNext());
  check("batchSize", [2]);
  c.insertMany([{_id: 2}, {_id: 3}]);
  print("events", stream.tryNext().documentKey._id, stream.tryNext().documentKey._id);
  const gets = d.system.profile.find({op: "getmore", "originatingCommand.comment": "change stream batch"})
    .sort({$natural: 1}).toArray();
  print("batch sizes", gets[0].originatingCommand.cursor.batchSize,
    gets.filter(entry => entry.nreturned > 0).map(entry => entry.command.batchSize));
} finally {
  stream.close();
  void d.setProfilingLevel(0);
}
