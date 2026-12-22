// parity: serial
// Requires a disposable server with enableTestCommands=true.
const d = db.getSiblingDB("__DB__".replace("/", "_"));
const admin = d.getSiblingDB("admin");
d.createCollection("c");
for (const [label, mode, data, id] of [
    ["exhausted", {times: 2}, {errorCode: 13435, errorLabels: ["RetryableWriteError"]}, 1],
    ["connection closed", {times: 1}, {closeConnection: true}, 2],
]) {
    const before = admin.runCommand({
        configureFailPoint: "failCommand", mode, data: {failCommands: ["insert"], ...data}
    }).count;
    try {
        print(label, d.c.insertOne({_id: id}).acknowledged);
    } catch (error) {
        print(label, error.name, error.code ?? null, (error.errorLabels ?? []).sort());
    } finally {
        const after = admin.runCommand({configureFailPoint: "failCommand", mode: "off"}).count;
        print("failed attempts", Number(after) - Number(before));
    }
    print("stored", d.c.countDocuments({_id: id}));
}
###
// A shutdown reply clears the pool, and the next command must recover on the same connection.
const d = db.getSiblingDB("__DB__".replace("/", "_"));
const admin = d.getSiblingDB("admin");
const host = d.getMongo().getURI().match(/^mongodb:\/\/(?:[^/]*@)?([^/?]+)/)[1];
// Use polling on both shells so the fixture does not depend on the phase of a streaming heartbeat.
const uri = "mongodb://" + host + "/?directConnection=true&serverSelectionTimeoutMS=2000"
    + "&serverMonitoringMode=poll&heartbeatFrequencyMS=500";
const retryMongo = new Mongo(uri + "&retryWrites=true");
const noRetryMongo = new Mongo(uri + "&retryWrites=false");
d.createCollection("c");
d.setProfilingLevel(2);
try {
    for (const [target, retry, id] of [[retryMongo.getDB(d.getName()), true, 1], [noRetryMongo.getDB(d.getName()), false, 2]]) {
        const comment = retry ? "shutdown retry" : "shutdown no retry";
        const before = admin.runCommand({
            configureFailPoint: "failCommand", mode: {times: 1},
            data: {failCommands: ["insert"], errorCode: 11600},
        }).count;
        try {
            print(comment, target.c.insertOne({_id: id}, {comment}).acknowledged);
        } catch (error) {
            print(comment, error.name, error.code, error.errorLabels.sort(), error.message.includes("RawDocumentBuf"));
        }
        print("next ping", target.runCommand({ping: 1}).ok);
        const after = admin.runCommand({configureFailPoint: "failCommand", mode: "off"}).count;
        print("failed attempts", Number(after) - Number(before));
        print("stored", target.c.countDocuments({_id: id}));
        if (retry) {
            const profile = d.system.profile.findOne({"command.comment": comment, ninserted: 1});
            print("retry wire", !!profile?.command.lsid, profile?.command.txnNumber instanceof Long);
        }
    }
} finally {
    void admin.runCommand({configureFailPoint: "failCommand", mode: "off"});
    retryMongo.close();
    noRetryMongo.close();
    void d.setProfilingLevel(0);
}
