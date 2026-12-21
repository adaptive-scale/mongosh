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
// Verify the original shutdown error and subsequent selection on the same connection.
const d = db.getSiblingDB("__DB__".replace("/", "_"));
const admin = d.getSiblingDB("admin");
d.c.insertOne({_id: 1});
admin.runCommand({
    configureFailPoint: "failCommand", mode: {times: 1},
    data: {failCommands: ["insert"], errorCode: 11600},
});
function outcome(label, fn) {
    try {
        print(label, fn());
    } catch (error) {
        print(label, error.name, error.code ?? null, (error.errorLabels ?? []).sort(),
            error.message.includes("RawDocumentBuf"));
    }
}
try {
    outcome("insert", () => d.c.insertOne({_id: 2}).acknowledged);
    outcome("next ping", () => d.runCommand({ping: 1}).ok);
} finally {
    try {
        void admin.runCommand({configureFailPoint: "failCommand", mode: "off"});
    } catch (error) {
        // The one-shot failpoint disarms once consumed, even if selection is still stale here.
        if (error.name !== "MongoServerSelectionError") throw error;
    }
}
