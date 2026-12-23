const d = db.getSiblingDB("__DB__");
d.createCollection("c");
const session = db.getMongo().startSession();
const writes = session.getDatabase(d.getName()).c;
try {
    session.withTransaction(async () => {
        writes.insertOne({_id: "before"});
        await Promise.resolve();
        writes.insertOne({_id: "after"});
        throw Error("rollback");
    });
} catch (error) {
    print(error.message, d.c.countDocuments());
}
const result = session.withTransaction(async () => {
    writes.insertOne({_id: "committed"});
    await new Promise(resolve => setTimeout(resolve, 1));
    writes.updateOne({_id: "committed"}, {$set: {ready: true}});
    return ["seen outside", d.c.findOne()];
});
print(result, d.c.findOne());
session.endSession();
###
// Only errors of the driver make withTransaction run its callback again.
const d = db.getSiblingDB("__DB__");
const session = db.getMongo().startSession();
let attempts = 0;
try {
    session.withTransaction(async () => {
        attempts++;
        const error = Error("custom label");
        error.hasErrorLabel = label => label === "TransientTransactionError";
        throw error;
    });
} catch (error) {
    print(error.message, attempts);
}
session.endSession();
###
const d = db.getSiblingDB("__DB__");
d.createCollection("c");
const [session, blocker] = [db.getMongo().startSession(), db.getMongo().startSession()];
const documents = owner => owner.getDatabase(d.getName()).c;
let attempts = 0;
blocker.startTransaction();
documents(blocker).insertOne({_id: 1, by: "blocker"});
session.withTransaction(async () => {
    await Promise.resolve();
    try {
        attempts++;
        documents(session).insertOne({_id: 1, by: "session"});
    } finally {
        if (attempts === 1) blocker.abortTransaction();
    }
});
session.endSession();
blocker.endSession();
print(attempts, d.c.find().toArray());
###
const d = db.getSiblingDB("__DB__");
d.createCollection("c");
const session = db.getMongo().startSession();
const scoped = session.getDatabase(d.getName()).c;
session.startTransaction();
scoped.insertMany([{_id: 1}], {session: null});
print("updated", scoped.updateOne({_id: 1}, {$set: {ok: true}}, {session: undefined}).modifiedCount);
print("inside", scoped.findOne({_id: 1}, {}, {session: null}), "outside", d.c.countDocuments());
session.abortTransaction();
session.endSession();
print("aborted", d.c.countDocuments());
###
const d = db.getSiblingDB("__DB__");
d.c.insertOne({_id: 0});
void d.setProfilingLevel(2);
const concern = comment => {
    const {readConcern = {}} = d.getCollection("system.profile").findOne({"command.comment": comment}).command;
    return Object.keys(readConcern).sort();
};
for (const causalConsistency of [true, false]) {
    const session = db.getMongo().startSession({causalConsistency});
    const {c} = session.getDatabase(d.getName());
    c.insertOne({causalConsistency});
    c.find().comment("plain " + causalConsistency).toArray();
    c.find().readConcern("majority").comment("majority " + causalConsistency).toArray();
    session.endSession();
    print(causalConsistency, concern("plain " + causalConsistency), concern("majority " + causalConsistency));
}
void d.setProfilingLevel(0);
###
const d = db.getSiblingDB("__DB__");
d.c.insertOne({_id: 1}, {writeConcern: {w: "majority"}});
db.getMongo().setReadConcern("majority");
const snapshot = db.getMongo().startSession({snapshot: true});
print("snapshot", snapshot.getDatabase(d.getName()).c.find().toArray());
snapshot.endSession();
db.getMongo().setReadPref("secondaryPreferred");
const session = db.getMongo().startSession();
session.startTransaction({readPreference: {mode: "primary"}});
print("primary", session.getDatabase(d.getName()).c.find().toArray());
session.commitTransaction();
session.endSession();
