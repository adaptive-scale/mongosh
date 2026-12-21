// parity: serial
// Select failpoint/wave4_retry explicitly on a disposable replica set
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
]) {
    const data = {failCommands: ["insert"], errorCode};
    if (errorLabels) data.errorLabels = errorLabels;
    admin.runCommand({configureFailPoint: "failCommand", mode: {times}, data});
    try {
        print(id, "acknowledged", c.insertOne({_id: id}).acknowledged);
    } catch (error) {
        print(id, error.name, error.code, Array.from(error.errorLabels || []).sort());
    } finally {
        void admin.runCommand({configureFailPoint: "failCommand", mode: "off"});
    }
}
print(c.find().sort({_id: 1}).toArray());
###
const admin = db.getSiblingDB("admin");
const database = "__DB__".replace("/", "_");
void db.getSiblingDB(database).createCollection("c");
const session = db.getMongo().startSession();
let callbacks = 0;
admin.runCommand({
    configureFailPoint: "failCommand", mode: {times: 1},
    data: {failCommands: ["commitTransaction"], errorCode: 50, errorLabels: ["UnknownTransactionCommitResult"]},
});
try {
    session.withTransaction(() => {
        callbacks++;
        session.getDatabase(database).c.insertOne({_id: 1});
    });
    print("committed");
} catch (error) {
    print(error.name, error.code, Array.from(error.errorLabels || []).sort());
} finally {
    void admin.runCommand({configureFailPoint: "failCommand", mode: "off"});
    session.endSession();
}
print("callbacks", callbacks, "stored", db.getSiblingDB(database).c.countDocuments());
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
