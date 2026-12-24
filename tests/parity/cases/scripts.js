db = db.getSiblingDB('__DB__'); db.inventory.insertMany([{ item: "journal", qty: 25, size: { h: 14, w: 21, uom: "cm" }, status: "A" }, { item: "notebook", qty: 50, size: { h: 8.5, w: 11, uom: "in" }, status: "A" }, { item: "paper", qty: 100, size: { h: 8.5, w: 11, uom: "in" }, status: "D" }]); db.inventory.find({ status: "A", $or: [{ qty: { $lt: 30 } }, { item: /^p/ }] }, { _id: 0 })
###
db = db.getSiblingDB('__DB__'); db.orders.insertMany([{ _id: 1, cust_id: "abc1", amount: 50 }, { _id: 2, cust_id: "xyz1", amount: 100 }, { _id: 3, cust_id: "abc1", amount: 25 }]); db.orders.aggregate([{ $group: { _id: "$cust_id", total: { $sum: "$amount" } } }, { $sort: { total: -1 } }], { cursor: { batchSize: 0 } })
###
db = db.getSiblingDB('__DB__'); db.orders.insertMany([{ _id: 1, a: 1 }]); db.orders.explain("executionStats").aggregate([{ $match: { a: 1 } }]).executionStats.nReturned
###
db = db.getSiblingDB('__DB__'); db.c.insertOne({ _id: 1, a: 1 }); db.c.findOneAndUpdate({ _id: 1 }, { $inc: { a: 1 } }, { returnOriginal: false })
###
db = db.getSiblingDB('__DB__'); var bulk = db.c.initializeOrderedBulkOp(); bulk.insert({ _id: 1 }); print(bulk.toString()); bulk.tojson()
###
db = db.getSiblingDB('__DB__'); var bulk = db.c.initializeOrderedBulkOp(); bulk.find({ _id: 9 }).upsert().updateOne({ $set: { a: 1 } }); var r = bulk.execute(); [r.nUpserted, r.getUpsertedIds(), r.getUpsertedIdAt(0), r.hasWriteErrors(), r.nInserted]
###
db = db.getSiblingDB('__DB__'); db.c.insertMany([{ _id: 1, loc: { type: "Point", coordinates: [-73.97, 40.77] } }]); db.c.createIndex({ loc: "2dsphere" }); db.c.find({ loc: { $near: { $geometry: { type: "Point", coordinates: [-73.9667, 40.78] }, $maxDistance: 5000 } } }).toArray()
###
db = db.getSiblingDB('__DB__'); db.c.insertMany([{ _id: 1, a: 1 }, { _id: 2, a: 2 }]); db.c.aggregate([{ $setWindowFields: { sortBy: { a: 1 }, output: { cum: { $sum: '$a', window: { documents: ['unbounded', 'current'] } } } } }])
###
db = db.getSiblingDB('__DB__'); db.c.insertOne({ _id: 1 }); db.c.aggregate([{ $addFields: { x: { $function: { body: function (a) { return a + 1 }, args: ['$_id'], lang: 'js' } } } }])
###
db = db.getSiblingDB('__DB__'); db.c.insertOne({ _id: 1 }); db.c.aggregate([{ $project: { x: { $dateToString: { date: new Date(0), format: '%Y' } }, y: { $toDecimal: 1.1 }, z: { $toLong: 5 } } }])
###
db = db.getSiblingDB('__DB__'); db.c.insertOne({ _id: 1, ref: DBRef('a', 1) }); var r = db.c.findOne().ref; [typeof r, r.constructor.name, r.$ref, r.collection, Object.keys(r)]
###
db = db.getSiblingDB('__DB__'); db.c.find({ _id: { $in: 5 } }).toArray()
###
db = db.getSiblingDB('__DB__'); db.c.find({ $and: [] }).toArray()
###
db = db.getSiblingDB('__DB__'); db.c.find().projection({ a: 1, b: 0 }).toArray()
###
db = db.getSiblingDB('__DB__'); db.c.find().toArray(5)
###
db = db.getSiblingDB('__DB__'); db.c.insertOne({ _id: 1 }); db.c.find().map(5).toArray()
###
db = db.getSiblingDB('__DB__'); db.c.find().tryNext()
###
// migration: batch update with bulk ops
db = db.getSiblingDB('__DB__'); db.users.insertMany(Array.from({ length: 50 }, (_, i) => ({ _id: i, name: 'User ' + i, email: i % 7 ? `u${i}@x.io` : null, tags: ['a', 'b'].slice(0, i % 3) })));
let ops = []; let n = 0;
db.users.find({ email: { $ne: null } }).sort({ _id: 1 }).forEach(u => { ops.push({ updateOne: { filter: { _id: u._id }, update: { $set: { domain: u.email.split('@')[1] } } } }); if (ops.length === 10) { n += db.users.bulkWrite(ops).modifiedCount; ops = [] } });
if (ops.length) n += db.users.bulkWrite(ops).modifiedCount;
print(`updated ${n}`); printjson(db.users.aggregate([{ $group: { _id: '$domain', n: { $sum: 1 } } }, { $sort: { _id: 1 } }]).toArray());
###
// index audit
db = db.getSiblingDB('__DB__'); db.a.createIndex({ x: 1 }); db.a.createIndex({ x: 1, y: -1 }, { name: 'xy' }); db.b.insertOne({});
db.getCollectionNames().sort().forEach(function (c) { var idx = db.getCollection(c).getIndexes(); print(c + ': ' + idx.length); idx.forEach(function (i) { print('  ' + i.name + ' ' + JSON.stringify(i.key) + (i.unique ? ' unique' : '')) }) })
###
// dedupe with aggregate
db = db.getSiblingDB('__DB__'); db.c.insertMany([{ _id: 1, k: 'a' }, { _id: 2, k: 'a' }, { _id: 3, k: 'b' }]); db.c.aggregate([{ $group: { _id: '$k', ids: { $push: '$_id' }, n: { $sum: 1 } } }, { $match: { n: { $gt: 1 } } }]).forEach(g => { g.ids.shift(); print(tojsonSafe(db.c.deleteMany({ _id: { $in: g.ids } }))) }); function tojsonSafe(x) { return JSON.stringify(x) }
###
// sequence counter
db = db.getSiblingDB('__DB__'); function next(name) { return db.counters.findOneAndUpdate({ _id: name }, { $inc: { seq: 1 } }, { upsert: true, returnDocument: 'after' }).seq } [next('a'), next('a'), next('b'), next('a')]
###
// transaction transfer
db = db.getSiblingDB('__DB__'); db.acc.insertMany([{ _id: 'A', bal: 100 }, { _id: 'B', bal: 0 }]); const s = db.getMongo().startSession(); const acc = s.getDatabase(db.getName()).acc; try { s.startTransaction(); acc.updateOne({ _id: 'A' }, { $inc: { bal: -30 } }); acc.updateOne({ _id: 'B' }, { $inc: { bal: 30 } }); if (acc.findOne({ _id: 'A' }).bal < 0) throw new Error('low'); s.commitTransaction() } catch (e) { s.abortTransaction(); print(e) } finally { s.endSession() } db.acc.find().toArray()
###
// date buckets
db = db.getSiblingDB('__DB__'); const base = Date.UTC(2024, 0, 1); db.e.insertMany(Array.from({ length: 48 }, (_, i) => ({ _id: i, at: new Date(base + i * 3600e3) }))); db.e.aggregate([{ $group: { _id: { $dateTrunc: { date: '$at', unit: 'day' } }, n: { $sum: 1 } } }, { $sort: { _id: 1 } }])
###
// big numbers
db = db.getSiblingDB('__DB__'); db.n.insertOne({ _id: 1, big: NumberLong('9007199254740993') }); const d = db.n.findOne(); [d.big.toString(), d.big.toNumber(), d.big.equals(NumberLong('9007199254740993')), d.big.add(1).toString(), String(d.big + 1)]
###
// explain summary
db = db.getSiblingDB('__DB__'); db.c.insertMany(Array.from({ length: 100 }, (_, i) => ({ _id: i, a: i % 10 }))); db.c.createIndex({ a: 1 }); const x = db.c.find({ a: 5 }).explain('executionStats'); ({ n: x.executionStats.nReturned, k: x.executionStats.totalKeysExamined, d: x.executionStats.totalDocsExamined, s: x.queryPlanner.winningPlan.inputStage.stage })
###
// validator failure details
db = db.getSiblingDB('__DB__'); db.createCollection('v', { validator: { $jsonSchema: { required: ['a'], properties: { a: { bsonType: 'int' } } } } }); try { db.v.insertOne({ _id: 1, a: 'x' }) } catch (e) { print(e.code, e.errInfo.details.schemaRulesNotSatisfied[0].operatorName); printjson(e.errInfo.details.schemaRulesNotSatisfied[0]) }
###
// string building of commands
db = db.getSiblingDB('__DB__'); const cmd = {}; cmd['count'] = 'c'; cmd.query = { a: { ['$g' + 't']: 1 } }; db.runCommand(cmd).n
###
// use of var hoisting, with and getters
db = db.getSiblingDB('__DB__'); var report = { get total() { return db.c.countDocuments() }, items: [] }; db.c.insertMany([{ _id: 1 }, { _id: 2 }]); report.items.push(report.total); report
