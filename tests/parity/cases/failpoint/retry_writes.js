// parity: serial
// Select failpoint/retry_writes explicitly on a disposable replica set
// started with --setParameter enableTestCommands=true.
const admin = db.getSiblingDB("admin");
const c = db.getSiblingDB("__DB__".replace("/", "_")).c;
c.insertOne({_id: 1});
for (const [command, label, read] of [
    ["find", "find", () => c.findOne({_id: 1})._id],
    ["aggregate", "aggregate", () => c.aggregate([{$match: {_id: 1}}]).toArray().length],
    ["aggregate", "count", () => c.countDocuments()],
]) {
    for (const times of [1, 2]) {
        admin.runCommand({
            configureFailPoint: "failCommand", mode: {times},
            data: {failCommands: [command], errorCode: 13436},
        });
        try {
            print(label, times, "result", read());
        } catch (error) {
            print(label, times, error.name, error.code);
        } finally {
            void admin.runCommand({configureFailPoint: "failCommand", mode: "off"});
        }
    }
}
###
const admin = db.getSiblingDB("admin");
const c = db.getSiblingDB("__DB__".replace("/", "_")).c;
for (const [id, times, errorCode, errorLabels] of [
    [1, 1, 10107, undefined],
    [2, 2, 10107, undefined],
    [3, 1, 10003, undefined],
    [4, 1, 10003, ["RetryableWriteError"]],
    [5, 1, 13435, undefined],
    [6, 2, 13436, undefined],
]) {
    const data = {failCommands: ["insert"], errorCode};
    if (errorLabels) data.errorLabels = errorLabels;
    const before = admin.runCommand({configureFailPoint: "failCommand", mode: {times}, data}).count;
    try {
        print(id, "acknowledged", c.insertOne({_id: id}).acknowledged);
    } catch (error) {
        print(id, error.name, error.code, Array.from(error.errorLabels || []).sort());
    } finally {
        const after = admin.runCommand({configureFailPoint: "failCommand", mode: "off"}).count;
        print("failed attempts", Number(after) - Number(before));
    }
}
print(c.find().sort({_id: 1}).toArray());
###
const admin = db.getSiblingDB("admin");
const database = "__DB__".replace("/", "_");
const d = db.getSiblingDB(database);
void d.createCollection("c");
const session = db.getMongo().startSession();
const manual = db.getMongo().startSession();
let callbacks = 0;
function failCommit() {
    return admin.runCommand({
        configureFailPoint: "failCommand", mode: {times: 1},
        data: {failCommands: ["commitTransaction"], errorCode: 50, errorLabels: ["UnknownTransactionCommitResult"]},
    }).count;
}
function stopFailPoint() {
    return admin.runCommand({configureFailPoint: "failCommand", mode: "off"}).count;
}
try {
    const before = failCommit();
    try {
        session.withTransaction(() => {
            callbacks++;
            session.getDatabase(database).c.insertOne({_id: 1});
        });
        print("committed");
    } catch (error) {
        print(error.name, error.code, Array.from(error.errorLabels || []).sort());
    } finally {
        print("failed attempts", Number(stopFailPoint()) - Number(before));
    }
    print("callbacks", callbacks, "stored", d.c.countDocuments());

    manual.startTransaction();
    manual.getDatabase(database).c.insertOne({_id: 2});
    const manualStart = failCommit();
    try {
        manual.commitTransaction();
        print("manual committed");
    } catch (error) {
        print("manual", error.name, error.code, Array.from(error.errorLabels || []).sort());
    } finally {
        print("manual failed attempts", Number(stopFailPoint()) - Number(manualStart));
    }
    print("stored after manual commit", d.c.find().toArray());
} finally {
    // An injected commit failure leaves the server transaction pending.
    void admin.runCommand({killSessions: [session.id, manual.id]});
    session.endSession();
    manual.endSession();
}
###
const admin = db.getSiblingDB("admin");
const database = "__DB__".replace("/", "_");
void db.getSiblingDB(database).createCollection("c");
const session = db.getMongo().startSession();
let callbacks = 0;
admin.runCommand({
    configureFailPoint: "failCommand", mode: {times: 1},
    data: {failCommands: ["insert"], errorCode: 10003, errorLabels: ["TransientTransactionError"]},
});
try {
    session.withTransaction(() => {
        callbacks++;
        session.getDatabase(database).c.insertOne({_id: 1});
    });
} finally {
    void admin.runCommand({configureFailPoint: "failCommand", mode: "off"});
    session.endSession();
}
print("callbacks", callbacks, "stored", db.getSiblingDB(database).c.countDocuments());
###
const admin = db.getSiblingDB("admin");
const d = db.getSiblingDB("__DB__".replace("/", "_"));
const c = d.c;
c.insertMany([5, 6, 7, 8, 9, 10].map(_id => ({_id, n: 0})));
const session = d.getMongo().startSession();
const s = session.getDatabase(d.getName()).c;
const host = d.getMongo().getURI().match(/^mongodb:\/\/(?:[^/]*@)?([^/?]+)/)[1];
const noRetryMongo = new Mongo("mongodb://" + host + "/?directConnection=true&retryWrites=false");
const noRetry = noRetryMongo.getDB(d.getName()).c;

let firstSession;
let firstTransaction;
let eligibleWrites = 0;
function run(label, command, write, shouldRetry) {
    const before = admin.runCommand({
        configureFailPoint: "failCommand", mode: {times: 1},
        data: {failCommands: [command], errorCode: 10107},
    }).count;
    try {
        write({comment: label});
        print(label, "succeeded");
    } catch (error) {
        print(label, error.name, error.code, error.errorLabels.sort());
    } finally {
        const after = admin.runCommand({configureFailPoint: "failCommand", mode: "off"}).count;
        print("failed attempts", Number(after) - Number(before));
    }

    if (shouldRetry) {
        // The profiler stores update and delete statements without their command's session fields.
        if (command === "insert" || command === "findAndModify") {
            const request = d.system.profile.findOne({"command.comment": label}).command;
            const lsid = EJSON.stringify(request.lsid);
            const transaction = Number(request.txnNumber);
            if (firstSession === undefined) {
                firstSession = lsid;
                firstTransaction = transaction;
            }
            print("session", !!request.lsid, lsid === firstSession, "txnNumber", request.txnNumber instanceof Long,
                transaction === firstTransaction + eligibleWrites);
        }
        eligibleWrites++;
    }
}

d.setProfilingLevel(2);
try {
    const update = {$inc: {n: 1}};
    run("insertOne", "insert", options => s.insertOne({_id: 1}, options), true);
    run("insertMany", "insert", options => s.insertMany([{_id: 2}, {_id: 3}], options), true);
    run("upsert", "update", options => s.updateOne({_id: 4}, update, {...options, upsert: true}), true);
    run("updateOne", "update", options => s.updateOne({_id: 5}, update, options), true);
    run("replaceOne", "update", options => s.replaceOne({_id: 6}, {n: 1}, options), true);
    run("deleteOne", "delete", options => s.deleteOne({_id: 7}, options), true);
    run("findAndModify", "findAndModify", options => s.findOneAndUpdate({_id: 8}, update, options), true);
    run("bulkWrite", "update", options => s.bulkWrite([{updateOne: {filter: {_id: 9}, update}}], options), true);
    run("updateMany", "update", options => s.updateMany({_id: 10}, update, options), false);
    run("retryWrites=false", "insert", options => noRetry.insertOne({_id: 11}, options), false);
    noRetry.insertOne({_id: 12}, {comment: "retry disabled"});
    const {command} = d.system.profile.findOne({"command.comment": "retry disabled"});
    print("retry disabled wire", !!command.lsid, command.txnNumber !== undefined);
    d.runCommand({insert: "c", documents: [{_id: 13}], comment: "raw command"});
    const raw = d.system.profile.findOne({"command.comment": "raw command"}).command;
    print("raw command wire", !!raw.lsid, raw.txnNumber !== undefined);
    print("stored", c.find().sort({_id: 1}).toArray().map(row => [row._id, row.n ?? null]));
} finally {
    session.endSession();
    noRetryMongo.close();
    void d.setProfilingLevel(0);
}
