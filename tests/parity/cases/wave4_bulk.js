// An update listed before inserts in an unordered collection bulk write.
const d = db.getSiblingDB("__DB__");
for (const ordered of [false, true]) {
    const c = d.getCollection(ordered ? "ordered" : "unordered");
    c.insertOne({_id: 1, n: 50});
    const result = c.bulkWrite([
        {updateMany: {filter: {n: {$gte: 21}}, update: {$set: {color: "blue"}}}},
        {insertOne: {document: {_id: 2, n: 23, color: "gray"}}},
        {insertOne: {document: {_id: 3, n: 14, color: "green"}}},
    ], {ordered});
    print(ordered, result.matchedCount, result.modifiedCount, result.insertedCount);
    print(c.find().sort({_id: 1}).toArray().map(doc => [doc._id, doc.color]));
}
###
// An interleaved insert makes the server's upsert index differ from the input index.
const d = db.getSiblingDB("__DB__");
for (const ordered of [false, true]) {
    const c = d.getCollection(ordered ? "ordered" : "unordered");
    c.insertOne({_id: 1, value: 1});
    const result = c.bulkWrite([
        {replaceOne: {filter: {_id: 1}, replacement: {_id: 1, value: 2}}},
        {insertOne: {document: {_id: 2, value: 3}}},
        {updateOne: {filter: {_id: 3}, update: {$set: {value: 4}}, upsert: true}},
    ], {ordered});
    print(ordered, result.insertedCount, result.matchedCount, result.upsertedCount);
    print(result.upsertedIds, c.find().sort({_id: 1}).toArray());
}
###
// An unknown write-concern field is ignored by the reference insert helper.
const c = db.getSiblingDB("__DB__").c;
for (const [id, writeConcern] of [[1, {error: 1}], [2, {w: -1}], [3, {w: 1}]]) {
    try {
        print(id, c.insertOne({_id: id}, {writeConcern}).acknowledged);
    } catch (error) {
        print(id, error.name, error.code, error.message);
    }
}
print(c.find().sort({_id: 1}).toArray());
