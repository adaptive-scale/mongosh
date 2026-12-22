// An explicit $db field must not be added twice when runCommand routes the aggregate.
const d = db.getSiblingDB("__DB__");
try {
    const result = d.runCommand({aggregate: 1, pipeline: [{$documents: [{x: 1}]}], cursor: {}, $db: d.getName()});
    print(result.ok, result.cursor.firstBatch);
} catch (error) {
    print(error.name, error.code ?? null, error.message);
}
###
// Report rename-to-self as well as a real destination collision without changing either collection.
const d = db.getSiblingDB("__DB__");
d.c.insertOne({_id: 1});
d.other.insertOne({_id: 2});
for (const destination of ["c", "other"]) {
    try {
        print(destination, d.c.renameCollection(destination).ok);
    } catch (error) {
        print(destination, error.name, error.code ?? null, error.message);
    }
}
print(d.c.findOne()._id, d.other.findOne()._id);
###
// Terminal cursor state after the server invalidates a change stream distinguishes next from tryNext.
const d = db.getSiblingDB("__DB__");
d.createCollection("c");
const stream = d.c.watch([], {maxAwaitTimeMS: 100});
try {
    print("initial", stream.tryNext());
    d.c.drop();
    let invalidated = false;
    for (let attempt = 0; attempt < 10 && !invalidated; attempt++) {
        const event = stream.tryNext();
        if (event) print("event", event.operationType);
        invalidated = event?.operationType === "invalidate";
    }
    print("invalidated", invalidated, "closed", stream.isClosed());
    for (const method of ["next", "tryNext"]) {
        try {
            print(method, stream[method]());
        } catch (error) {
            print(method, error.name, error.code ?? null);
        }
    }
    stream.disableBlockWarnings();
    print("hasNext after invalidate", stream.hasNext());
    void stream.close();
    try {
        print("explicit next", stream.next());
    } catch (error) {
        print("explicit next", error.name, error.message);
    }
    print("hasNext after close", stream.hasNext());
} finally {
    void stream.close();
}
###
// The declared socket timeout and query maxTimeMS are separate controls.
const c = db.getSiblingDB("__DB__").c;
c.insertOne({_id: 1});
for (const [label, find] of [
    ["cursor", () => c.find({$where: "sleep(300); return true"}).maxTimeMS(50)],
    ["option", () => c.find({$where: "sleep(300); return true"}, null, {maxTimeMS: 50})],
    ["invalid option", () => c.find({}, null, {maxTimeMS: "invalid"})],
]) {
    try {
        print(label, find().toArray().length);
    } catch (error) {
        print(label, error.name, error.code ?? null);
    }
}
print("ping", c.getDB().runCommand({ping: 1}).ok);
###
// Compare operation metadata without recording volatile session IDs or timestamps.
const d = db.getSiblingDB("__DB__");
const {inprog} = d.adminCommand({currentOp: 1, "command.currentOp": 1});
const {clientMetadata} = inprog.find(op => op.command.currentOp === 1);
const {os} = clientMetadata;
print("metadata keys", Object.keys(os).sort());
print("architecture spelling", ["x64", "x86_64"].includes(os.architecture) ? os.architecture : "other");
###
// Inspect legacy read-preference validation without executing a state-changing command.
const mongo = db.getMongo();
for (const [label, args] of [
    ["option object", [{mode: "secondaryPreferred"}]],
    ["hedge without tags", ["secondaryPreferred", {hedge: {enabled: true}}]],
    ["valid mode and tags", ["secondaryPreferred", []]],
]) {
    try {
        mongo.setReadPref(...args);
        print(label, mongo.getReadPrefMode(), mongo.getReadPrefTagSet() ?? null);
    } catch (error) {
        print(label, error.name, error.code ?? null, error.message);
    } finally {
        mongo.setReadPref("primary");
    }
}
###
// Report an invalid replica-set helper argument on a test deployment.
try {
    print(rs.freeze("bogus"));
} catch (error) {
    print(error.name, error.code ?? null, error.message);
}
###
// Name and options validation should happen before attempting to create a view.
const d = db.getSiblingDB("__DB__");
try {
    print(d.createView(7, "source", []));
} catch (error) {
    print(error.name, error.code ?? null, error.message);
}
print(d.getCollectionNames());
###
// Command-level parse and validation changes must not affect later work on the same connection.
const d = db.getSiblingDB("__DB__");
for (const [label, run] of [
    ["find filter", () => d.c.find("bad").toArray()],
    ["update filter", () => d.c.updateOne("bad", {$set: {x: 1}})],
    ["delete filter", () => d.c.deleteMany("bad")],
    ["bad projection", () => d.c.find({}, "bad").toArray()],
    ["bad options", () => d.c.aggregate([], 7).toArray()],
    ["bad hint", () => d.c.find().hint(null).toArray()],
    ["bad collation", () => d.c.find().collation("bad").toArray()],
    ["command string", () => d.runCommand("ping").ok],
]) {
    try {
        print(label, JSON.stringify(run()));
    } catch (error) {
        print(label, error.name, error.code ?? null);
    }
}
print("ping", d.runCommand({ping: 1}).ok);
###
// Distinguish wrapper failure from the write concern itself.
const d = db.getSiblingDB("__DB__");
d.createCollection("c");
const session = d.getMongo().startSession({defaultTransactionOptions: {writeConcern: {w: "noSuchMode"}}});
try {
    session.startTransaction({writeConcern: {w: "noSuchMode"}});
    session.getDatabase(d.getName()).c.insertOne({_id: 1});
    try {
        print("commit", session.commitTransaction());
    } catch (error) {
        print("commit", error.name, error.code ?? null, error.codeName ?? null);
    }
} finally {
    void session.endSession();
}
print("stored", d.c.countDocuments());
