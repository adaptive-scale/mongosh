const c = db.getSiblingDB("__DB__").c;
const numeric = new Map([["1", "legitimate"], [1, "must not overwrite"]]);
const strings = new Map([["1", "legitimate"]]);
c.insertOne({_id: 1, value: strings});
for (const [label, attempt] of [
  ["insert", () => c.insertOne({_id: 2, value: numeric})],
  ["filter", () => c.find({value: numeric}).toArray()],
  ["root filter", () => c.find(numeric).toArray()],
  ["filter upsert", () => c.updateOne({_id: 3, value: numeric}, {$set: {upserted: true}}, {upsert: true})],
  ["update upsert", () => c.updateOne({_id: 4}, {$set: {value: numeric}}, {upsert: true})],
]) {
  try {
    print(label, attempt());
  } catch (error) {
    print(label, error.name, error.message);
  }
}
print("string-key filter", c.find({value: strings}).toArray().map(doc => doc._id));
print("stored", c.find().toArray());
for (const [label, map] of [["numeric", numeric], ["string", strings]]) {
  try {
    print(label, EJSON.stringify({map}));
  } catch (error) {
    print(label, error.name, error.message);
  }
}
