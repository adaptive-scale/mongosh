const hello = db.adminCommand({hello: 1});
if ((hello.hosts ?? []).length + (hello.passives ?? []).length < 2) {
  throw new Error("This case requires a multi-member replica set");
}
const d = db.getSiblingDB("__DB__");
d.c.insertOne({_id: 1}, {writeConcern: {w: "majority"}});
const [address, query = ""] = db.getMongo().getURI().split("?");
const options = query.split("&").filter(option => option && !/^(?:replicaSet|directConnection|readPreference)=/i.test(option));
options.push("replicaSet=" + encodeURIComponent(hello.setName), "readPreference=secondary");
const mongo = new Mongo(address + "?" + options.join("&"));
try {
  const secondary = mongo.getDB("__DB__");
  let seed;
  for (let attempt = 0; attempt < 30 && !seed; attempt++) {
    seed = secondary.c.findOne({_id: 1});
    if (!seed) sleep(100);
  }
  print("secondary read", seed?._id);
  const session = mongo.startSession();
  try {
    const transactional = session.getDatabase("__DB__").c;
    session.startTransaction();
    for (const [label, attempt] of [
      ["transaction read", () => transactional.findOne({_id: 1})],
      ["transaction write", () => transactional.insertOne({_id: 2}).acknowledged],
      ["transaction bulk write", () => transactional.bulkWrite([
        {updateOne: {filter: {_id: 2}, update: {$set: {committed: true}}}},
      ]).modifiedCount],
      ["transaction read after write", () => transactional.findOne({_id: 2})],
      ["raw transaction write", () => session.getDatabase("__DB__").runCommand({
        insert: "c", documents: [{_id: 3}],
      }).ok],
      ["primary sees uncommitted write", () => d.c.findOne({_id: 2}) !== null],
      ["commit", () => session.commitTransaction()],
    ]) {
      try {
        print(label, String(attempt()));
      } catch (error) {
        print(label, error.name);
      }
    }
  } finally {
    session.endSession();
  }
} finally {
  mongo.close();
}
print("primary ids", d.c.find().sort({_id: 1}).toArray().map(doc => doc._id));
print("committed update", d.c.findOne({_id: 2})?.committed);
