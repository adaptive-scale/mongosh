const c = db.getSiblingDB("__DB__").c;
c.insertMany([{_id: 1}, {_id: 2}, {_id: 3}]);
const cursor = c.find().sort({_id: 1});
print("first", cursor.next()._id);
cursor.close();
try {
  print("after close", cursor.next()?._id);
} catch (error) {
  print("after close", error.name);
}
###
const c = db.getSiblingDB("__DB__").c;
c.insertMany([{_id: 1}, {_id: 2}, {_id: 3}, {_id: 4}]);
const cursor = c.find().sort({_id: 1});
for (const doc of cursor) {
  print("first", doc._id);
  break;
}
try {
  print("after break", cursor.next()?._id);
} catch (error) {
  print("after break", error.name);
}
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
