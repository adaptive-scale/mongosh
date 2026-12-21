const d = db.getSiblingDB("__DB__");
const c = d.c;
d.setProfilingLevel(2);
try {
    try {
        c.insertOne({_id: 1, value: "x".repeat(17 * 1024 * 1024)}, {comment: "oversized"});
        print("inserted");
    } catch (error) {
        print(error.name, error.code, error.message);
    }
    print("profiled inserts", d.system.profile.countDocuments({"command.insert": "c", "command.comment": "oversized"}));
    print(c.countDocuments(), d.getCollectionNames().includes("c"));
} finally {
    void d.setProfilingLevel(0);
}
###
const d = db.getSiblingDB("__DB__");
for (const [label, operation] of [
    ["cloneDatabase", () => d.cloneDatabase("localhost")],
    ["cloneCollection", () => d.cloneCollection("localhost", "c")],
    ["copyDatabase", () => d.copyDatabase("a", "b")],
    ["printSlaveReplicationInfo", () => d.printSlaveReplicationInfo()],
]) {
    try {
        operation();
    } catch (error) {
        print(label, error.name, error.code, Object.keys(error).sort());
    }
}
###
print("Option", typeof DBQuery.Option);
print("batch size", String(DBQuery.shellBatchSize));
###
const d = db.getSiblingDB("__DB__");
try {
    const result = d.runCommand({
        aggregate: 1, $db: d.getName(), pipeline: [{$documents: [{value: 42}]}], cursor: {},
    });
    print(result.cursor.firstBatch);
} catch (error) {
    print(error.name, error.code, error.message);
}
###
const d = db.getSiblingDB("__DB__");
d.c.insertMany([{_id: 1}, {_id: 2}, {_id: 3}, {_id: 4}]);
d.setProfilingLevel(2);
try {
    for (const [label, options] of [
        ["collection nested", {cursor: {batchSize: 2}}],
        ["collection top level", {batchSize: 2}],
    ]) {
        const ids = d.c.aggregate([{$sort: {_id: 1}}], {...options, comment: label}).toArray();
        const entry = d.system.profile.findOne({"command.aggregate": "c", "command.comment": label});
        print(label, entry.command.cursor, ids.map(doc => doc._id));
    }
} finally {
    void d.setProfilingLevel(0);
}
###
const d = db.getSiblingDB("__DB__");
d.setProfilingLevel(2);
try {
    const pipeline = [{$documents: [{_id: 1}, {_id: 2}, {_id: 3}, {_id: 4}]}];
    for (const [label, options] of [
        ["database nested", {cursor: {batchSize: 2}}],
        ["database top level", {batchSize: 2}],
    ]) {
        const ids = d.aggregate(pipeline, {...options, comment: label}).toArray();
        const entry = d.system.profile.findOne({"command.aggregate": 1, "command.comment": label});
        print(label, entry.command.cursor, ids.map(doc => doc._id));
    }
} finally {
    void d.setProfilingLevel(0);
}
###
const d = db.getSiblingDB("__DB__");
d.c.insertOne({_id: 1});
d.setProfilingLevel(2);
try {
    print(d.c.findOne({_id: 1}, {}, {comment: "findOne wire", batchSize: 2}));
    const {command} = d.system.profile.findOne({"command.find": "c", "command.comment": "findOne wire"});
    print("limit", command.limit, "batchSize", command.batchSize, "singleBatch", String(command.singleBatch));
} finally {
    void d.setProfilingLevel(0);
}
###
const d = db.getSiblingDB("__DB__");
d.setProfilingLevel(2);
try {
    d.c.insertOne({_id: 1}, {comment: "retryable insert"});
    const {command} = d.system.profile.findOne({"command.insert": "c", "command.comment": "retryable insert"});
    print("session", !!command.lsid, "transaction number", command.txnNumber !== undefined);
    print(d.c.findOne());
} finally {
    void d.setProfilingLevel(0);
}
###
const d = db.getSiblingDB("__DB__");
for (const [label, target] of [["database", d], ["collection", d.c]]) {
    try {
        const cursor = target.checkMetadataConsistency(d);
        print(label, "cursor");
        print(cursor.toArray());
    } catch (error) {
        print(label, error.name, String(error.code), error.message.split("\n")[0]);
    }
}
