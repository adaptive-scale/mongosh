db = db.getSiblingDB('__DB__'); db.getMongo().bulkWrite([])
###
db = db.getSiblingDB('__DB__'); db.c.bulkWrite([null])
###
db = db.getSiblingDB('__DB__'); var b = db.c.initializeOrderedBulkOp(); b.find({}).update()
###
db = db.getSiblingDB('__DB__'); var b = db.c.initializeOrderedBulkOp(); b.insert()
###
db = db.getSiblingDB('__DB__'); var b = db.c.initializeOrderedBulkOp(); b.insert([{ _id: 1 }, { _id: 2 }]); b.execute().nInserted
###
db = db.getSiblingDB('__DB__'); var b = db.c.initializeOrderedBulkOp(); b.insert({ _id: 1 }); b.insert({ _id: 1 }); try { b.execute() } catch (e) { var w = e.writeErrors[0]; print(w.toString()); print(w.toJSON ? w.toJSON() : 'no'); print(w.getOperation(), w.code, w.index); print(Object.keys(w)) }
###
db = db.getSiblingDB('__DB__'); var b = db.c.initializeOrderedBulkOp(); b.insert({ _id: 1 }); b.find({}).arrayFilters([{ 'e.a': 1 }]).update({ $set: { 'a.$[e]': 1 } }); b.find({}).collation({ locale: 'en' }).hint({ _id: 1 }).delete(); b.tojson()
###
db = db.getSiblingDB('__DB__'); var n = db.getName(); db.getMongo().bulkWrite([{ name: 'insertOne', namespace: n + '.c', document: { _id: 1 } }, { name: 'insertOne', namespace: n + '.c', document: { _id: 1 } }])
###
db = db.getSiblingDB('__DB__'); var n = db.getName(); db.getMongo().bulkWrite([{ name: 'insertOne', namespace: n + '.c', document: { _id: 1 } }, { name: 'insertOne', namespace: n + '.c', document: { _id: 1 } }], { ordered: false, verboseResults: true })
###
db = db.getSiblingDB('__DB__'); var n = db.getName(); db.getMongo().bulkWrite([{ name: 'insertOne', namespace: n + '.c', document: { _id: 1 } }], { writeConcern: { w: 0 }, ordered: false })
###
db = db.getSiblingDB('__DB__'); var n = db.getName(); db.getMongo().bulkWrite([{ name: 'insertOne', namespace: n + '.c', document: { _id: 1 } }], { writeConcern: { w: 0 }, verboseResults: true })
###
db = db.getSiblingDB('__DB__'); var n = db.getName(); db.getMongo().bulkWrite([{ name: 'updateOne', namespace: n + '.c', filter: {}, update: { a: 1 } }])
###
db = db.getSiblingDB('__DB__'); try { db.getMongo().bulkWrite([{ insertOne: { namespace: db.getName() + '.c', document: { _id: 1 } } }, { insertOne: { namespace: db.getName() + '.c', document: { _id: 1 } } }]) } catch (e) { print(e.name, e.message, e.partialResult?.insertedCount) }
###
db = db.getSiblingDB('__DB__'); const b = db.c.initializeOrderedBulkOp(); try { b.find() } catch (e) { print(e.name, e.message) } try { b.find({}).update({ a: 1 }) } catch (e) { print(e.name, e.message) } try { b.find({}).replaceOne({ $set: { a: 1 } }) } catch (e) { print(e.name, e.message) } try { b.execute() } catch (e) { print(e.name, e.message) }
###
db = db.getSiblingDB('__DB__'); const b = db.c.initializeUnorderedBulkOp(); b.insert({ _id: 1 }); b.find({ _id: 1 }).upsert().updateOne({ $set: { a: 1 } }); print(JSON.stringify(b.toJSON())); b.execute(); try { b.execute() } catch (e) { print(e.name, e.message) } b.getOperations()
###
db = db.getSiblingDB('__DB__'); const s = db.getMongo().startSession(); const c = s.getDatabase(db.getName()).c; db.c.insertOne({ _id: 0 }); s.startTransaction(); try { c.initializeUnorderedBulkOp().execute() } catch (e) { print(e.name, e.message) } try { print(c.bulkWrite([{ insertOne: { document: { _id: 5 } } }, { updateOne: { filter: { _id: 0 }, update: { $set: { a: 1 } } } }]).insertedCount) } catch (e) { print(e.name, e.message) } s.abortTransaction(); db.c.countDocuments()
###
// A batch counts the array keys of its documents, and an oversized document stops the whole insert.
const c = db.getSiblingDB("__DB__").c;
const payload = "x".repeat(430);
const documents = Array.from({length: 40000}, (_, i) => ({_id: i, payload}));
print(Object.keys(c.insertMany(documents).insertedIds).length, c.countDocuments());
for (const ordered of [true, false]) {
    try {
        c.insertMany([{_id: "before"}, {_id: "too large", payload: "x".repeat(16 * 1024 * 1024)}], {ordered});
    } catch (error) {
        print(ordered, error.name, c.countDocuments({_id: "before"}));
    }
}
###
const c = db.getSiblingDB("__DB__").c;
const bulk = c.initializeOrderedBulkOp();
const finder = bulk.find({_id: 1}).upsert();
finder.updateOne({$set: {reused: false}});
try { finder.updateOne({$set: {reused: true}}); } catch (error) { print(error.name, error.message); }
bulk.execute();
print(c.find().toArray());
