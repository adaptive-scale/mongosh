db = db.getSiblingDB('__DB__'); db['a-b'].insertOne({ _id: 1 }); db['a-b'].find()
###
db = db.getSiblingDB('__DB__'); var n = db.getName(); db.getMongo().bulkWrite([{ name: 'updateOne', namespace: n + '.c', filter: { _id: 9 }, update: { $set: { a: 1 } }, upsert: true }, { name: 'deleteMany', namespace: n + '.c', filter: {} }], { verboseResults: true })
###
db = db.getSiblingDB('__DB__'); db.createCollection('cap', { capped: true, size: 4096 }); db.cap.insertOne({ _id: 1 }); var c = db.cap.find().tailable({ awaitData: true }).maxAwaitTimeMS(20); [c.tryNext(), c.tryNext()]
###
db = db.getSiblingDB('__DB__'); new Binary(new ArrayBuffer(2))
###
db = db.getSiblingDB('__DB__'); db.c.insertOne({ _id: 1, s: 'x'.repeat(20000) }); db.c.findOne()
###
db = db.getSiblingDB('__DB__'); db.c.find().map()
###
#!/usr/bin/env mongosh
###
db = db.getSiblingDB('__DB__'); new Array(5)
###
db = db.getSiblingDB('__DB__'); db.c.insertMany(Array.from({ length: 30 }, (_, i) => ({ _id: i }))); db.c.find().pretty()
###
db = db.getSiblingDB('__DB__'); db.c.insertOne({ _id: 1, r: DBRef('a', ObjectId('65a1f0c2e4b0a1b2c3d4e5f6'), 'd', { f: 1 }) }); db.c.findOne()
###
db = db.getSiblingDB('__DB__'); db.c.updateOne({}, { $set: { b: 1 } }, { maxTimeMS: 'x' })
###
db = db.getSiblingDB('__DB__'); db.c.insertMany([{ _id: 1, t: 'foo bar' }, { _id: 2, t: 'foo' }]); db.c.createIndex({ t: 'text' }); db.c.find({ $text: { $search: 'foo' } }, { s: { $meta: 'textScore' } }).sort({ s: { $meta: 'textScore' } }).toArray()
