const d = db.getSiblingDB("__DB__");
d.c.insertMany([{_id: 1}, {_id: 2}]);
try {
    d.c.convertToCapped();
} catch (error) {
    print(error.name, error.code, error.codeName, error.message);
}
print(d.c.isCapped(), d.c.countDocuments());
print(d.c.convertToCapped(100001).ok);
print(d.c.isCapped(), d.c.find().sort({$natural: 1}).toArray());
###
const d = db.getSiblingDB("__DB__");
d.createCollection("c", {capped: true, size: 4096});
const row = id => ({_id: id, pad: "x".repeat(200)});
d.c.insertMany(Array.from({length: 5}, (_, i) => row(i)));
const cursor = d.c.find().tailable(true);
print("first", cursor.tryNext()._id, "buffered", cursor.objsLeftInBatch());
for (let i = 5; i < 40; i++) {
    d.c.insertOne(row(i));
}
print("old documents remaining", d.c.countDocuments({_id: {$lt: 5}}));
try {
    for (let i = 0; i < 6; i++) {
        const document = cursor.tryNext();
        if (document === null) break;
        print("read", document._id, "buffered", cursor.objsLeftInBatch());
    }
} catch (error) {
    print(error.name, error.code, error.codeName);
}
print("after rollover", cursor.isClosed(), cursor.isExhausted());
cursor.close();
print("after close", cursor.isClosed(), cursor.isExhausted());
###
const d = db.getSiblingDB("__DB__");
d.source.insertOne({_id: 1});
for (const [label, args] of [
    ["view name", [7, "source", []]],
    ["source name", ["view", 7, []]],
    ["missing pipeline", ["view", "source"]],
]) {
    try {
        d.createView(...args);
    } catch (error) {
        print(label, error.name, error.code, error.message);
    }
    print("collections", d.getCollectionNames().sort(), "views", d.getCollectionInfos({type: "view"}).length,
        "source", d.source.findOne());
}
###
const d = db.getSiblingDB("__DB__");
d.c.insertOne({_id: 1});
for (const dropTarget of [false, true]) {
    try {
        d.c.renameCollection("c", dropTarget);
    } catch (error) {
        const original = error.originalError;
        print(dropTarget, error.name, error.code, error.codeName, error.message);
        print("original", original?.code, original?.codeName, original?.message);
    }
    print(d.getCollectionNames(), d.c.findOne());
}
###
const d = db.getSiblingDB("__DB__");
d.source.insertOne({_id: 1, visible: true});
d.createView("visible", "source", [{$match: {visible: true}}]);
print("before rename", d.visible.find().toArray());
d.source.renameCollection("renamed");
print("after rename", d.visible.find().toArray(), d.renamed.findOne());
###
const d = db.getSiblingDB("__DB__");
d.createCollection("c", {validator: {$jsonSchema: {
    required: ["value"], properties: {value: {bsonType: "int"}},
}}});
try {
    d.c.insertOne({_id: 1, value: "invalid"});
} catch (error) {
    print("strict insert", error.code);
}
d.c.insertOne({_id: 1, value: "invalid"}, {bypassDocumentValidation: true});
d.c.insertOne({_id: 2, value: 2});
d.runCommand({collMod: "c", validationLevel: "moderate", validationAction: "error"});
print("invalid to invalid", d.c.updateOne({_id: 1}, {$set: {value: "still invalid"}}).modifiedCount);
try {
    d.c.updateOne({_id: 2}, {$set: {value: "invalid"}});
} catch (error) {
    print("valid to invalid", error.code);
}
const {validationLevel, validationAction} = d.getCollectionInfos({name: "c"})[0].options;
print(validationLevel, validationAction, d.c.find().sort({_id: 1}).toArray());
