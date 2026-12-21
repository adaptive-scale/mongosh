// Each operation sees a different collection state if writes run in input order.
const d = db.getSiblingDB("__DB__");
for (const [label, ordered, insertFirst] of [
    ["unordered", false, false], ["ordered", true, false], ["insertFirst", false, true],
]) {
    const c = d.getCollection(label);
    c.insertMany([{_id: 1, n: 50}, {_id: 4, n: 40}]);
    const insert2 = {insertOne: {document: {_id: 2, n: 23, color: "gray"}}};
    const insert3 = {insertOne: {document: {_id: 3, n: 14, color: "green"}}};
    const updateMany = {updateMany: {filter: {n: {$gte: 21}}, update: {$set: {color: "blue"}}}};
    const update3 = {updateOne: {filter: {_id: 3}, update: {$set: {color: "gold"}}}};
    const delete2 = {deleteOne: {filter: {_id: 2}}};
    const delete4 = {deleteOne: {filter: {_id: 4}}};
    const ops = insertFirst
        ? [insert2, insert3, updateMany, update3, delete2, delete4]
        : [delete2, updateMany, insert2, delete4, update3, insert3];
    const result = c.bulkWrite(ops, {ordered});
    print(label, "counts", result.matchedCount, result.modifiedCount, result.insertedCount, result.deletedCount);
    print(c.find().sort({_id: 1}).toArray());
}
###
// An interleaved insert makes the server's upsert index differ from the input index.
const d = db.getSiblingDB("__DB__");
for (const [label, ordered, insertFirst] of [
    ["unordered", false, false], ["ordered", true, false], ["insertFirst", false, true],
]) {
    const c = d.getCollection(label);
    c.insertOne({_id: 1, value: 1});
    const replace = {replaceOne: {filter: {_id: 1}, replacement: {_id: 1, value: 2}}};
    const insert = {insertOne: {document: {_id: 2, value: 3}}};
    const upsert3 = {updateOne: {filter: {_id: 3}, update: {$set: {value: 4}}, upsert: true}};
    const remove = {deleteOne: {filter: {_id: 7}}};
    const upsert4 = {updateOne: {filter: {_id: 4}, update: {$set: {value: 5}}, upsert: true}};
    const ops = insertFirst ? [insert, replace, upsert3, upsert4, remove] : [replace, insert, upsert3, remove, upsert4];
    const result = c.bulkWrite(ops, {ordered});
    print(label, result.insertedCount, result.matchedCount, result.modifiedCount, result.deletedCount, result.upsertedCount);
    print(result.upsertedIds, c.find().sort({_id: 1}).toArray());
}
###
// An unknown write-concern field is ignored by the reference insert helper.
const d = db.getSiblingDB("__DB__");
const c = d.c;
d.setProfilingLevel(2);
try {
    for (const [id, writeConcern] of [[1, {error: 1}], [2, {w: -1}], [3, {w: 1, error: 1}], [4, {wtimeoutMS: 500, j: false}]]) {
        try {
            print(id, c.insertOne({_id: id}, {writeConcern, comment: "concern-" + id}).acknowledged);
        } catch (error) {
            print(id, error.name, error.code, error.message);
        }
    }
    for (const id of [1, 3, 4]) {
        const {command} = d.system.profile.findOne({"command.insert": "c", "command.comment": "concern-" + id});
        print("wire", id, command.writeConcern ?? null);
    }
    print(c.find().sort({_id: 1}).toArray());
} finally {
    void d.setProfilingLevel(0);
}
