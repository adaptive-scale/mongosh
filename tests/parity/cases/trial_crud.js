// Print the affected documents as well as the operation result.
const c = db.getSiblingDB("__DB__").c;
c.insertMany([{_id: 1}, {_id: 2}]);
try {
  print("modified", c.updateMany({}, {$set: {updated: true}}, {sort: {_id: -1}}).modifiedCount);
} catch (error) {
  print(error.name, String(error.code));
}
print(c.find({updated: true}).sort({_id: 1}).toArray().map(doc => doc._id));
###
const c = db.getSiblingDB("__DB__").c;
c.insertMany([{_id: 1}, {_id: 2}]);
print("normal", c.countDocuments({}));
print("explain", c.countDocuments({}, {explain: true}));
###
const c = db.getSiblingDB("__DB__").c;
for (const method of ["bulkWrite", "insertMany"]) {
  try {
    c[method]([]);
    print(method, "accepted");
  } catch (error) {
    print(method, error.name, error.message);
  }
}
print("count", c.countDocuments());
###
const c = db.getSiblingDB("__DB__").c;
try {
  c.insertMany([{_id: 1, marker: true}, null, {_id: 3, marker: true}]);
  print("inserted");
} catch (error) {
  print(error.name);
}
print("count", c.countDocuments(), "marked", c.countDocuments({marker: true}));
###
const c = db.getSiblingDB("__DB__").c;
for (const input of [null, "str"]) {
  try {
    c.insertOne(input);
    print(JSON.stringify(input), "inserted");
  } catch (error) {
    print(JSON.stringify(input), error.name);
  }
}
print("count", c.countDocuments());
print("keys", c.find().toArray().map(doc => Object.keys(doc).filter(key => key !== "_id").sort().join(",")).sort());
###
const d = db.getSiblingDB("__DB__");
for (const method of ["replaceOne", "findOneAndReplace"]) {
  const c = d.getCollection(method);
  c.insertOne({_id: 1, marker: true});
  try {
    c[method]({_id: 1});
    print(method, "accepted");
  } catch (error) {
    print(method, error.name);
  }
  print(c.findOne({_id: 1}));
}
###
const c = db.getSiblingDB("__DB__").c;
c.insertOne({_id: 1});
try {
  print(c.findOneAndDelete({_id: 1}, {returnDocument: "bogus"}));
} catch (error) {
  print(error.name, error.message);
}
print("count", c.countDocuments());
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
for (const method of ["find", "findOne", "deleteOne", "updateOne", "countDocuments"]) {
  try {
    const result = c[method]("bad filter", {$set: {value: 1}});
    if (method === "find") result.toArray();
    print(method, "accepted");
  } catch (error) {
    print(method, error.name, String(error.code));
  }
}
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
