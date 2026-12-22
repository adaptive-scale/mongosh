db = db.getSiblingDB('__DB__'); db.c.drop({ writeConcern: { w: 50, wtimeout: 50 } })
###
db = db.getSiblingDB('__DB__'); db.c.insertMany([{ _id: 1 }, { _id: 2 }, { _id: 3 }]); db.c.find().map(d => d._id == 2 ? null : d._id).toArray()
###
db = db.getSiblingDB('__DB__'); db.c.insertMany([{ _id: 1 }, { _id: 2 }, { _id: 3 }]); db.c.aggregate([{ $sort: { _id: 1 } }]).map(d => d._id == 2 ? null : d._id).toArray()
###
db = db.getSiblingDB('__DB__'); db.c.insertMany([{ _id: 1 }, { _id: 2 }, { _id: 3 }]); db.c.find().map(d => d._id == 2 ? 0 : d._id).itcount()
###
db = db.getSiblingDB('__DB__'); db.c.updateOne({}, { $set: { a: 1 } }, { writeConcern: { w: 0 } })
###
db = db.getSiblingDB('__DB__'); db.c.deleteMany({}, { writeConcern: { w: 0 } })
###
db = db.getSiblingDB('__DB__'); db.c.bulkWrite([{ insertOne: { document: { _id: 1 } } }], { writeConcern: { w: 0 } })
###
db = db.getSiblingDB('__DB__'); print(db.c.findOneAndDelete({}, { writeConcern: { w: 0 } }))
###
db = db.getSiblingDB('__DB__'); try { db.c.insertOne({ _id: 1 }, { writeConcern: { w: 50, wtimeout: 50 } }) } catch (e) { print(typeof e.result.opTime.t, e.result.writeConcernError.code) }
###
db = db.getSiblingDB('__DB__'); var bulk = db.c.initializeOrderedBulkOp(); bulk.insert({ _id: 1 }); bulk.insert({ _id: 1 }); try { bulk.execute() } catch (e) { print(typeof e.result.getWriteErrors, typeof e.result.hasWriteErrors) }
###
try { new Mongo('mongodb://127.0.0.1:1/?serverSelectionTimeoutMS=50').getDBs() } catch (e) { print(e.name, e.message, Object.keys(e), e.cause && e.cause.name) }
###
try { db.getSiblingDB('__DB__').c.bar() } catch (e) { print(e.message) }
###
db = db.getSiblingDB('__DB__'); db.c.insertOne({ _id: 1 }); db.c.find().forEach(5)
###
db = db.getSiblingDB('__DB__'); db.c.insertOne({ _id: 1, 'a\0b': 1 })
###
db.getSiblingDB('__DB__').c.find({}, {}, 5).toArray()
###
DBRef('a')
###
bsonsize([1])
###
try { Mongo('mongodb://127.0.0.1:1/?serverSelectionTimeoutMS=50') } catch (e) { print(e.name, e.message) }
###
db = db.getSiblingDB('__DB__'); db.c.insertMany([{ _id: 1 }, { _id: 2 }]); function* ids() { for (const d of db.c.find()) yield d._id }; [...ids()]
