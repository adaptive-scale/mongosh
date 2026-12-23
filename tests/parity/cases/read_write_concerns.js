const d = db.getSiblingDB("__DB__");
d.c.insertOne({value: 1});
void d.setProfilingLevel(2);
const received = comment => d.getCollection("system.profile").findOne({"command.comment": comment}).command.readConcern;
db.getMongo().setReadConcern("majority");
d.c.find().comment("find-default").toArray();
d.c.find().readConcern("local").comment("find-override").toArray();
d.c.aggregate([], {comment: "aggregate-default"}).toArray();
d.c.aggregate([], {readConcern: {level: "local"}, comment: "aggregate-override"}).toArray();
db.getMongo().setReadConcern("local");
for (const comment of ["find-default", "find-override", "aggregate-default", "aggregate-override"]) print(comment, received(comment));
void d.setProfilingLevel(0);
###
// The server list and the data reads take the read concern of the URI differently.
const uri = db.getMongo().getURI();
for (const level of ["majority", "available", "linearizable", "snapshot", "local"]) {
    const mongo = new Mongo(uri + (uri.includes("?") ? "&" : "/?") + "readConcernLevel=" + level);
    print(level, mongo.getReadConcern(), mongo.getDBs().databases.some(entry => entry.name === "admin"), mongo.getDBNames().includes("admin"));
    mongo.close();
}
###
const d = db.getSiblingDB("__DB__");
d.c.insertOne({value: 1});
const writeConcern = {w: 2, wtimeout: 50};
for (const [name, action] of Object.entries({
    insert: () => d.c.insertOne({_id: "written"}, {writeConcern}),
    out: () => d.c.aggregate([{$out: "copy"}], {writeConcern}).toArray(),
    merge: () => d.c.aggregate([{$merge: "copy"}], {writeConcern}).toArray(),
    create: () => d.createCollection("created", {writeConcern}),
    createIndex: () => d.c.createIndex({value: 1}, {writeConcern}),
    runCommand: () => d.runCommand({insert: "c", documents: [{}], writeConcern}),
    createUser: () => d.createUser({user: "concern", pwd: "x", roles: []}, writeConcern),
    dropUser: () => d.dropUser("concern", writeConcern),
})) {
    try { action(); print(name, "succeeded"); } catch (error) { print(name, error.name, error.code); }
}
print(d.c.countDocuments({_id: "written"}), d.getCollectionNames().sort());
###
const d = db.getSiblingDB("__DB__");
d.c.insertOne({value: 1});
d.copy.insertOne({value: 1});
db.getMongo().setWriteConcern({w: 2, wtimeout: 50});
const attempt = (name, action) => {
    try { action(); print(name, "succeeded"); } catch (error) { print(name, error.name, error.code); }
};
attempt("insert", () => d.c.insertOne({_id: "default"}));
attempt("insert with its own concern", () => d.c.insertOne({_id: "override"}, {writeConcern: {w: 1}}));
attempt("createCollection", () => d.createCollection("created"));
attempt("createView", () => d.createView("view", "c", []));
attempt("createIndex", () => d.c.createIndex({other: 1}));
attempt("out", () => d.c.aggregate([{$out: "copy"}]).toArray());
attempt("drop", () => d.copy.drop());
attempt("runCommand", () => d.runCommand({insert: "c", documents: [{_id: "raw"}]}));
for (const options of [undefined, {writeConcern: {w: 1}}]) attempt("commit", () => {
    const session = db.getMongo().startSession();
    try {
        session.startTransaction(options);
        session.getDatabase(d.getName()).c.insertOne({});
        session.commitTransaction();
    } finally {
        session.endSession();
    }
});
print(d.c.find({_id: {$type: "string"}}).sort({_id: 1}).toArray(), d.getCollectionNames().sort());
###
// Operations inherit the concerns of the URI, and raw commands do not.
const uri = db.getMongo().getURI();
const mongo = new Mongo(uri + (uri.includes("?") ? "&" : "/?") + "readConcernLevel=majority&w=2&wtimeoutMS=50");
const d = mongo.getDB("__DB__");
const attempt = (name, action) => {
    try { action(); print(name, "succeeded"); } catch (error) { print(name, error.name, error.code); }
};
attempt("insert", () => d.c.insertOne({_id: 1}));
attempt("insert with its own concern", () => d.c.insertOne({_id: 2}, {writeConcern: {w: 1}}));
attempt("createIndex", () => d.c.createIndex({value: 1}));
attempt("runCommand", () => d.runCommand({insert: "c", documents: [{_id: 3}]}));
void d.runCommand({profile: 2});
print(d.c.find().readConcern("local").sort({_id: 1}).toArray());
d.c.find().comment("inherited").toArray();
void d.runCommand({profile: 0});
print(d.getCollection("system.profile").findOne({"command.comment": "inherited"}).command.readConcern);
mongo.close();
