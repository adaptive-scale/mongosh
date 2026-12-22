// Only inspect the helper's pipeline and validate the returned size independently.
const d = db.getSiblingDB("__DB__");
d.c.insertOne({_id: 1, value: "payload"});
d.setProfilingLevel(2);
try {
    print("positive sizes", [d.c.dataSize(), d.c.storageSize(), d.c.totalSize(), d.c.totalIndexSize()].every(size => size > 0));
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
    print(d.c.findOneAndReplace({_id: 1}, {values: [3]}, {upsert: true}));
    print(d.c.findOneAndDelete({_id: 1}));
    for (const {command} of d.system.profile.find({"command.findAndModify": "c"}).sort({$natural: 1}).toArray()) {
        print("defaults", String(command.remove), String(command.upsert), String(command.new));
        if (command.arrayFilters) print(command.arrayFilters);
    }
    print("remaining", d.c.countDocuments());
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
print("OS fields", os.name, /^\d+\.\d+/.test(os.version), os.type);
###
const d = db.getSiblingDB("__DB__");
d.c.insertOne({value: 1});
d.setProfilingLevel(2);
try {
    const unused = d.c.watch([], {maxAwaitTimeMS: 30, comment: "unpolled"});
    unused.close();
    print("closed before polling", unused.isClosed());
    const session = d.getMongo().startSession();
    try {
        for (const [label, collection] of [["implicit", d.c], ["explicit", session.getDatabase(d.getName()).c]]) {
            const stream = collection.watch([], {maxAwaitTimeMS: 30, comment: label});
            print(label, stream.tryNext(), stream.isClosed());
            const {command} = d.system.profile.findOne({"command.getMore": {$exists: true}, "command.comment": label});
            const cursorId = command.getMore;
            const live = () => d.getSiblingDB("admin").aggregate([
                {$currentOp: {idleCursors: true, allUsers: true}},
                {$match: {"cursor.cursorId": cursorId}},
            ]).hasNext();
            const sameId = (a, b) => a != null && b != null && EJSON.stringify(a) === EJSON.stringify(b);
            print("session", !!command.lsid, label === "implicit" || sameId(command.lsid?.id, session.id.id));
            print("live before close", live());
            stream.close();
            const filter = {"command.killCursors": "c", "command.cursors": cursorId};
            const killed = d.system.profile.findOne(filter);
            print("killed at return", !!killed, sameId(killed?.command?.lsid, command.lsid), stream.isClosed(), !live());
            stream.close();
            print("kill count after repeated close", d.system.profile.countDocuments(filter));
        }
    } finally {
        session.endSession();
    }
    print("unpolled aggregates", d.system.profile.countDocuments({"command.aggregate": "c", "command.comment": "unpolled"}));
} finally {
    void d.setProfilingLevel(0);
}
