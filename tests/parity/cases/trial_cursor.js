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
const c = db.getSiblingDB("__DB__").c;
for (const pipeline of [null, 5]) {
  const label = JSON.stringify(pipeline);
  try {
    const cursor = c.aggregate(pipeline);
    print(label, "constructed");
    print(label, cursor.toArray().length);
  } catch (error) {
    print(label, error.name, String(error.code));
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
###
const c = db.getSiblingDB("__DB__").c;
for (const args of [
  ["primary", {enabled: true}],
  [{mode: "primary", hedge: {enabled: true}}],
]) {
  try {
    c.find().readPref(...args);
    print("accepted");
  } catch (error) {
    print(error.name, String(error.code));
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
