// Run through the normal shell executable on each authenticated replica set.
const database = db.getSiblingDB("shell_compat");
const collection = database.getCollection("entries");
const version = database.version();
const wire = database.adminCommand({isMaster: 1}).maxWireVersion;
const check = (condition, message) => {
    if (!condition) throw new Error(`${version}: ${message}`);
};

check(database.createCollection("entries").ok === 1, "create collection");
check(collection.insertMany(Array.from({length: 5}, (_, i) => ({_id: i, value: i}))).acknowledged, "insert");
check(database.getCollectionInfos().some(info => info.name === collection.getName()), "list collections");
check(collection.createIndex({value: 1}) === "value_1", "create index");
check(collection.getIndexes().some(index => index.name === "value_1"), "list indexes");
check(collection.updateOne({_id: 0}, {$set: {updated: true}}).modifiedCount === 1, "update");
check(collection.findOne({_id: 0}).updated, "find one");
check(collection.find().sort({_id: 1}).batchSize(2).toArray().length === 5, "find and getMore");
check(collection.aggregate([{$match: {_id: {$gte: 2}}}]).toArray().length === 3, "aggregation");
check(collection.deleteOne({_id: 4}).deletedCount === 1, "delete");

const session = database.getMongo().startSession();
try {
    const scoped = session.getDatabase(database.getName()).getCollection(collection.getName());
    check(scoped.findOne({_id: 0}).updated, "session read");
    if (wire >= 7) {
        session.startTransaction();
        scoped.insertOne({_id: "transaction"});
        session.commitTransaction();
        check(collection.find({_id: "transaction"}).readConcern("local").tryNext() !== null, "transaction committed");
    } else {
        let rejected = false;
        try {
            session.startTransaction();
        } catch (error) {
            rejected = /transactions/i.test(error.message);
        }
        check(rejected, "transactions are unavailable on this server");
    }
} finally {
    session.endSession();
}

const stream = collection.watch([], {maxAwaitTimeMS: 100});
try {
    check(stream.tryNext() === null, "new change stream is idle");
    collection.insertOne({_id: "change"});
    let change = null;
    for (let attempt = 0; attempt < 20 && change === null; attempt++) change = stream.tryNext();
    check(change?.fullDocument?._id === "change", "change stream receives an insert");
} finally {
    stream.close();
}
print(`MongoDB ${version} (wire ${wire}) passed authenticated shell compatibility`);
