// parity: serial
// Requires a disposable server with enableTestCommands=true.
const admin = db.getSiblingDB("admin");
const database = "__DB__".replace("/", "_");
db.getSiblingDB(database).c.insertOne({_id: 1});
const host = db.getMongo().getURI().match(/^mongodb:\/\/(?:[^/]*@)?([^/?]+)/)[1];
for (const [label, options] of [
    ["default", ""], ["retryWrites=false", "&retryWrites=false"], ["retryReads=false", "&retryReads=false"],
]) {
    const connection = new Mongo("mongodb://" + host + "/?directConnection=true" + options);
    const c = connection.getDB(database).c;
    try {
        for (const [method, command, read] of [
            ["find", "find", () => c.find({_id: 1}).toArray().map(doc => doc._id)],
            ["aggregate", "aggregate", () => c.aggregate([{$match: {_id: 1}}]).toArray().map(doc => doc._id)],
            ["countDocuments", "aggregate", () => c.countDocuments({_id: 1})],
        ]) {
            for (const times of [1, 2]) {
                const before = admin.runCommand({
                    configureFailPoint: "failCommand", mode: {times},
                    data: {failCommands: [command], errorCode: 13436},
                }).count;
                try {
                    print(label, method, times, read());
                } catch (error) {
                    print(label, method, times, error.name, error.code);
                } finally {
                    const after = admin.runCommand({configureFailPoint: "failCommand", mode: "off"}).count;
                    print("failed attempts", Number(after) - Number(before));
                }
            }
        }
    } finally {
        void connection.close();
    }
}
print("stored", db.getSiblingDB(database).c.find().toArray().map(doc => doc._id));
