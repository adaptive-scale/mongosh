const d = db.getSiblingDB("__DB__");
const filter = {group: 1};
const update = {$set: {updated: true}};
const sort = {_id: -1};
for (const [label, write] of [
  ["updateMany", c => c.updateMany(filter, update, {sort})],
  ["bulkWrite", c => c.bulkWrite([{updateMany: {filter, update, sort}}])],
]) {
  const c = d.getCollection(label);
  c.insertMany([{_id: 1, group: 1}, {_id: 2, group: 1}, {_id: 3, group: 0}]);
  if (label === "updateMany") {
    const plan = c.updateMany(filter, {$set: {explained: true}}, {sort, explain: true});
    print("explain sent sort", "sort" in plan.command.updates[0]);
  }
  const result = write(c);
  print(label, "acknowledged", result.acknowledged, "matched", result.matchedCount, "modified", result.modifiedCount);
  print(c.find().sort({_id: 1}).toArray());
}
###
const c = db.getSiblingDB("__DB__").c;
c.insertMany([{_id: 1}, {_id: 2}]);
print("normal", c.countDocuments({}));
print("explain", c.countDocuments({}, {explain: true}));
###
const d = db.getSiblingDB("__DB__");
d.seeded.insertOne({_id: 1, keep: "original"});
for (const method of ["bulkWrite", "insertMany"]) {
  for (const name of ["missing", "seeded"]) {
    try {
      d.getCollection(name)[method]([]);
      print(method, name, "accepted");
    } catch (error) {
      print(method, name, error.name, error.message);
    }
  }
}
print("collections", d.getCollectionNames().sort());
print("stored", d.seeded.find().toArray());
###
const c = db.getSiblingDB("__DB__").c;
try {
  const {insertedIds} = c.insertMany([{_id: 1}, null, undefined, "é", {_id: 5}]);
  for (const id of Object.values(insertedIds)) {
    print(c.findOne({_id: id}, {_id: 0}));
  }
} catch (error) {
  print(error.name);
}
try {
  c.insertMany([{_id: 6}, , {_id: 7}]);
  print("sparse array accepted");
} catch (error) {
  print(error.name, error.message);
}
print("count", c.countDocuments());
###
const c = db.getSiblingDB("__DB__").c;
for (const input of [null, "str", "", "é😀", JSON.parse('{"__proto__":{"marker":1},"own":2}')]) {
  try {
    const {insertedId} = c.insertOne(input);
    print(JSON.stringify(input), insertedId._bsontype, JSON.stringify(c.findOne({_id: insertedId}, {_id: 0})));
  } catch (error) {
    print(JSON.stringify(input), error.name);
  }
}
print("count", c.countDocuments());
###
const d = db.getSiblingDB("__DB__");
for (const method of ["replaceOne", "findOneAndReplace"]) {
  const c = d.getCollection(method);
  for (const [label, args] of [["omitted", []], ["undefined", [undefined]], ["null", [null]]]) {
    c.insertOne({_id: label, marker: true});
    try {
      c[method]({_id: label}, ...args);
      print(method, label, "accepted");
    } catch (error) {
      print(method, label, error.name, error.message);
    }
    print(c.findOne({_id: label}));
  }
}
###
const c = db.getSiblingDB("__DB__").c;
c.insertMany([{_id: 1, group: 1}, {_id: 2, group: 1}, {_id: 3, group: 0}]);
const options = {returnDocument: "bogus", sort: {_id: -1}, projection: {group: 0}};
const plan = c.findOneAndDelete({group: 1}, {...options, explain: true});
print("explained remove", plan.command.remove);
print("deleted", c.findOneAndDelete({group: 1}, options));
print("no match", c.findOneAndDelete({group: 2}, options));
try {
  c.findOneAndUpdate({_id: 1}, {$set: {unexpected: true}}, {returnDocument: "bogus"});
  print("update accepted");
} catch (error) {
  print("update rejected", error.name, error.code);
}
print("remaining", c.find().sort({_id: 1}).toArray());
###
const c = db.getSiblingDB("__DB__").c;
c.insertOne({_id: 1, original: true});
try {
  const plan = c.replaceOne({_id: 1}, {replacement: true}, {explain: true});
  print("explained", !!plan.queryPlanner);
} catch (error) {
  print(error.name);
}
print(c.findOne({_id: 1}));
###
const c = db.getSiblingDB("__DB__").c;
c.insertMany([{_id: 1, value: 7}, {_id: 2, value: 7}]);
try {
  const explanation = c.distinct("value", {}, {explain: true});
  print(Array.isArray(explanation), !!explanation.queryPlanner);
} catch (error) {
  print(error.name);
}
###
const c = db.getSiblingDB("__DB__").c;
c.insertOne({_id: 1, hits: 0});
for (const [label, write] of [
  ["deleteMany", () => c.deleteMany({_id: 1}, {explain: true})],
  ["findOneAndDelete", () => c.findOneAndDelete({_id: 1}, {explain: true})],
  ["findOneAndUpdate", () => c.findOneAndUpdate({_id: 1}, {$inc: {hits: 1}}, {explain: true})],
]) {
  const {command} = write();
  print(label, "ordered", String(command.ordered), "remove", String(command.remove), "upsert", String(command.upsert));
}
print(c.findOne({_id: 1}));
###
const c = db.getSiblingDB("__DB__").c;
try {
  c.bulkWrite([{insertOne: {document: {_id: 1}}}], {writeConcern: {w: 2}});
  print("accepted");
} catch (error) {
  print(error.name, String(error.code), String(error.codeName));
}
print("count", c.countDocuments());
###
const c = db.getSiblingDB("__DB__").c;
c.insertOne({_id: 1, value: 0});
for (const method of ["find", "findOne", "deleteOne", "updateOne", "countDocuments"]) {
  try {
    const result = c[method]("bad filter", {$set: {value: 1}});
    if (method === "find") result.toArray();
    print(method, "accepted");
  } catch (error) {
    print(method, error.name, String(error.code));
  }
}
for (const [label, attempt] of [
  ["find array", () => c.find([]).toArray()],
  ["find null", () => c.find(null).toArray()],
  ["delete null", () => c.deleteOne(null)],
  ["count null", () => c.countDocuments(null)],
  ["update null filter", () => c.updateMany(null, {$set: {value: 1}})],
  ["update null document", () => c.updateOne({}, null)],
  ["update missing document", () => c.updateOne({})],
  ["update empty pipeline", () => c.updateOne({}, [])],
  ["replace bad filter", () => c.replaceOne("bad", {value: 1})],
  ["replace pipeline", () => c.replaceOne({}, [{$set: {value: 1}}])],
  ["find and update bad filter", () => c.findOneAndUpdate("bad", {$set: {value: 1}})],
  ["find and update bad document", () => c.findOneAndUpdate({}, "bad")],
  ["find and delete null filter", () => c.findOneAndDelete(null)],
  ["bulk missing filter", () => c.bulkWrite([{updateOne: {update: {$set: {value: 1}}}}])],
  ["bulk null update", () => c.bulkWrite([{updateOne: {filter: {}, update: null}}])],
  ["bulk invalid insert", () => c.bulkWrite([{insertOne: {document: "bad"}}])],
]) {
  try {
    attempt();
    print(label, "accepted");
  } catch (error) {
    print(label, error.name, error.message);
  }
}
print("stored", c.find().toArray());
###
const c = db.getSiblingDB("__DB__").c;
c.insertMany([{_id: 1, n: 1}, {_id: 2, n: 2}]);
print("modified", c.updateOne({}, {$set: {picked: true}}, {sort: {n: -1}}).modifiedCount);
print("picked", c.findOne({picked: true})._id);
###
const d = db.getSiblingDB("__DB__");
d.createCollection("readings", {timeseries: {timeField: "at", metaField: "site"}});
d.readings.insertMany([
  {at: ISODate("2020-01-01T00:00:00Z"), site: "north", value: 2},
  {at: ISODate("2020-01-01T00:01:00Z"), site: "south", value: 3},
  {at: ISODate("2020-01-01T00:02:00Z"), site: "north", value: 4},
]);
print(d.readings.aggregate([
  {$group: {_id: "$site", total: {$sum: "$value"}}}, {$sort: {_id: 1}},
]).toArray());
