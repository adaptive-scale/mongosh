const c = db.getSiblingDB("__DB__").c;
c.insertMany(Array.from({length: 6}, (_, i) => ({_id: i + 1})));

const unopened = c.find().sort({_id: 1});
unopened.close();
print("unopened", unopened.hasNext(), unopened.next(), unopened.tryNext(), unopened.toArray());

const cursor = c.find().sort({_id: 1}).batchSize(10);
print("first", cursor.next()._id);
cursor.close();
print("final batch has next", cursor.hasNext());
print("after close", [cursor.next()._id, cursor.tryNext()._id, ...cursor.toArray().map(doc => doc._id)]);
print("exhausted", cursor.isExhausted(), cursor.next());

const active = c.find().sort({_id: 1}).batchSize(2);
print("active first", active.next()._id);
active.close();
print("closed active batch", active.objsLeftInBatch(), active.hasNext(), active.toArray());
for (const method of ["next", "tryNext"]) {
  try {
    print(method, active[method]());
  } catch (error) {
    print(method, error.name);
  }
}
###
const c = db.getSiblingDB("__DB__").c;
c.insertMany(Array.from({length: 6}, (_, i) => ({_id: i + 1})));
const cursor = c.find().sort({_id: 1}).batchSize(10);
for (const doc of cursor) {
  print("first", doc._id, "buffered inside loop", cursor.objsLeftInBatch());
  break;
}
print("after break", [cursor.next()._id, cursor.tryNext()._id, ...cursor.toArray().map(doc => doc._id)]);
print("exhausted", cursor.isExhausted(), cursor.next());

const active = c.aggregate([{$sort: {_id: 1}}], {batchSize: 2});
for (const doc of active) {
  print("active first", doc._id);
  break;
}
print("after active break", active.isClosed(), active.objsLeftInBatch(), active.hasNext());
try {
  print("active next", active.next());
} catch (error) {
  print("active next", error.name);
}

const mapped = c.find().sort({_id: 1}).batchSize(2).map(doc => ({_id: doc._id * 10}));
for (const doc of mapped) {
  print("mapped first", doc._id);
  break;
}
print("after mapped break", [mapped.next()._id, ...mapped.toArray().map(doc => doc._id)]);
###
const d = db.getSiblingDB("__DB__");
for (const [label, source, pipeline] of [
  ["collection null", d.c, null],
  ["database null", d, null],
  ["null stage", d.c, [{$match: {}}, null, {$limit: 1}]],
  ["number stage", d.c, 5],
]) {
  try {
    const cursor = source.aggregate(pipeline);
    print(label, "constructed");
    print(label, cursor.toArray().length);
  } catch (error) {
    print(label, error.name, String(error.code), error.message);
  }
}
###
const c = db.getSiblingDB("__DB__").c;
c.insertOne({_id: 1});
for (const [option, value] of [["maxTimeMS", "x"], ["hint", null], ["collation", "x"]]) {
  try {
    const cursor = c.find()[option](value);
    print(option, cursor.toArray().length);
  } catch (error) {
    print(option, error.name, String(error.code));
  }
}
const invalidOptions = c.find({}, {}, {maxTimeMS: "x", hint: null, collation: "x"}).explain().command;
print("ignored options", ["maxTimeMS", "hint", "collation"].map(key => Object.hasOwn(invalidOptions, key)));
const validOptions = c.find({}, {}, {maxTimeMS: 2000, hint: {_id: 1}, collation: {locale: "simple"}}).explain().command;
print("forwarded options", validOptions.maxTimeMS, validOptions.hint._id, validOptions.collation.locale);
const ignored = {maxTimeMS: "x", hint: null, collation: "x"};
print("other read results", [
  c.aggregate([], ignored).toArray().length,
  c.countDocuments({}, ignored),
  c.estimatedDocumentCount(ignored),
  c.distinct("_id", {}, ignored),
]);
print("update with ignored options", c.updateOne({_id: 1}, {$set: { _id: 1 }}, {maxTimeMS: "x", hint: null}).matchedCount);
###
const c = db.getSiblingDB("__DB__").c;
c.insertOne({_id: 1});
for (const [label, args] of [
  ["hedge in tag position", ["primary", {enabled: true}]],
  ["plain object", [{mode: "primary", hedge: {enabled: true}}]],
  ["primary hedge", ["primary", [], {enabled: true}]],
  ["nested hedge", ["primaryPreferred", [], {hedge: {enabled: true}}]],
  ["bad hedge flag", ["primaryPreferred", [], {enabled: 1}]],
  ["null hedge flag", ["primaryPreferred", [], {enabled: null}]],
  ["valid hedge", ["primaryPreferred", [], {enabled: false}]],
]) {
  try {
    const cursor = c.find().readPref(...args);
    print(label, "set");
    print(label, "count", cursor.toArray().length);
  } catch (error) {
    print(label, error.name, String(error.code), error.message);
  }
}
for (const method of ["explain", "size"]) {
  try {
    c.find().readPref("primaryPreferred", [], {enabled: 1})[method]();
    print(method, "accepted");
  } catch (error) {
    print(method, error.name, String(error.code), error.message);
  }
}
###
const c = db.getSiblingDB("__DB__").c;
c.insertMany([{_id: 1}, {_id: 2}, {_id: 3}]);
for (const size of [0, -1, 1]) {
  const cursor = c.find().sort({_id: 1}).batchSize(size);
  print(size, cursor.toArray().map(doc => doc._id));
}
###
const d = db.getSiblingDB("__DB__");
d.source.insertMany([{_id: 1, n: 2}, {_id: 2, n: 3}]);
d.source.aggregate([{$match: {_id: 1}}, {$out: "target"}]).toArray();
d.source.aggregate([{$merge: "target"}]).toArray();
print(d.target.find().sort({_id: 1}).toArray());
###
(async function () {
  const c = db.getSiblingDB("__DB__").c;
  await c.insertMany(Array.from({length: 6}, (_, i) => ({_id: i + 1})));
  const cursor = c.find().sort({_id: 1}).batchSize(10);
  for await (const doc of cursor) {
    print("first", doc._id);
    break;
  }
  const next = await cursor.next();
  const rest = await cursor.toArray();
  print("after async break", [next._id, ...rest.map(doc => doc._id)]);

  const active = c.find().sort({_id: 1}).batchSize(2);
  for await (const doc of active) {
    print("active first", doc._id);
    break;
  }
  print("after active async break", active.objsLeftInBatch(), await active.hasNext(), await active.toArray());
  try {
    print("active next", await active.next());
  } catch (error) {
    print("active next", error.name);
  }
})();
