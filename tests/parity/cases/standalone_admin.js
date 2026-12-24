const hello = db.hello();
if (hello.setName || hello.msg === "isdbgrid") throw new Error("This case requires a standalone server");
const c = db.getSiblingDB("__DB__").c;
c.insertOne({_id: 1, value: 7});
c.createIndex({value: 1});
const result = c.reIndex();
print("reindexed", result.ok, result.nIndexesWas, result.nIndexes);
print(c.getIndexes().map(index => index.name).sort());
print(c.findOne({_id: 1}));
###
const hello = db.hello();
if (hello.setName || hello.msg === "isdbgrid") throw new Error("This case requires a standalone server");
const admin = db.getSiblingDB("admin");
print("rotated", admin.rotateCertificates().ok);
print("ping", admin.runCommand({ping: 1}).ok);
