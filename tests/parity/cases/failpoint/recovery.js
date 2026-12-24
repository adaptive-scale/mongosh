// parity: serial
// Requires a disposable server with enableTestCommands=true.
const d = db.getSiblingDB("__DB__".replace("/", "_"));
const failNext = (command, data) => db.adminCommand({
    configureFailPoint: "failCommand", mode: {times: 1}, data: {failCommands: [command], ...data},
});
const nextId = stream => {
    let event;
    while (!(event = stream.tryNext())) {}
    return event.documentKey._id;
};
for (const [id, failure] of Object.entries({
    network: {closeConnection: true}, cursor: {errorCode: 43}, other: {errorCode: 96},
})) {
    const stream = d.c.watch([], {maxAwaitTimeMS: 100});
    d.c.insertOne({_id: id + 1});
    const first = nextId(stream);
    d.c.insertOne({_id: id + 2});
    failNext("getMore", failure);
    try { print(first, nextId(stream)); } catch (error) { print(first, error.name, error.code); }
    stream.close();
}
###
const d = db.getSiblingDB("__DB__".replace("/", "_"));
const failNext = (command, data) => db.adminCommand({
    configureFailPoint: "failCommand", mode: {times: 1}, data: {failCommands: [command], ...data},
});
failNext("insert", {writeConcernError: {code: 189, errmsg: "stepdown"}, errorLabels: ["RetryableWriteError"]});
print("retried", d.c.insertOne({_id: 1}));
failNext("update", {closeConnection: true});
try {
    d.c.bulkWrite([{insertOne: {document: {_id: 2}}}, {updateMany: {filter: {}, update: {$set: {a: 1}}}}]);
} catch (error) {
    print(error.name, error.result.insertedCount, error.result.insertedIds);
}
print(d.c.find().sort({_id: 1}).toArray());
