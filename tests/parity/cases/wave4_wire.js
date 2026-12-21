// Only inspect the helper's pipeline and validate the returned size independently.
const d = db.getSiblingDB("__DB__");
d.c.insertOne({_id: 1, value: "payload"});
d.setProfilingLevel(2);
try {
    print("positive sizes", [d.c.dataSize(), d.c.storageSize(), d.c.totalSize()].every(size => size > 0));
    const entries = d.system.profile.find({"command.aggregate": "c"}).sort({$natural: 1}).toArray();
    for (const entry of entries) print(JSON.stringify(entry.command.pipeline));
} finally {
    void d.setProfilingLevel(0);
}
###
// Capture stable findAndModify fields and check array-filtered update behavior.
const d = db.getSiblingDB("__DB__");
d.c.insertOne({_id: 1, values: [1, 2]});
d.setProfilingLevel(2);
try {
    print(d.c.findOneAndUpdate({_id: 1}, {$inc: {"values.$[small]": 4}}, {
        arrayFilters: [{small: {$lt: 2}}], returnDocument: "after",
    }));
    const {command} = d.system.profile.findOne({"command.findAndModify": "c"});
    print("defaults", String(command.remove), String(command.upsert), "txnNumber", command.txnNumber !== undefined);
    print(command.arrayFilters);
} finally {
    void d.setProfilingLevel(0);
}
###
const c = db.getSiblingDB("__DB__").c;
c.insertMany([{_id: 1, score: 3}, {_id: 2, score: 8}]);
const name = c.createIndex({score: 1}, {
    name: "eligible", hidden: true, partialFilterExpression: {score: {$gte: 5}},
});
const index = c.getIndexes().find(index => index.name === name);
print(index.name, index.key, index.hidden, index.partialFilterExpression);
const result = c.updateMany({score: {$gte: 5}}, [{$set: {twice: {$multiply: ["$score", 2]}}}]);
print(result.modifiedCount, c.find().sort({_id: 1}).toArray());
###
// Inspect only our own currentOp and the stable parts of its client metadata.
const comment = "__DB__";
const {inprog} = db.adminCommand({currentOp: 1, comment, "command.comment": comment});
const {clientMetadata, appName} = inprog.find(op => op.command.currentOp === 1);
const {os, application} = clientMetadata;
print("application agrees", appName === application.name);
print("OS fields", typeof os.name, typeof os.version, os.type);
