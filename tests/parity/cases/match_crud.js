db = db.getSiblingDB('__DB__'); db.c.save({ a: 1 })
###
db = db.getSiblingDB('__DB__'); db.c.remove()
###
db = db.getSiblingDB('__DB__'); db.c.findAndModify()
###
db = db.getSiblingDB('__DB__'); db.c.insert()
###
db = db.getSiblingDB('__DB__'); db.c.insertOne({ _id: [1] })
###
db = db.getSiblingDB('__DB__'); db.c.insertOne({ _id: /a/ })
###
db = db.getSiblingDB('__DB__'); db.c.updateOne({ _id: 1 }, { $set: { a: 1 }, b: 2 })
###
db = db.getSiblingDB('__DB__'); db.c.updateOne({ _id: 1 }, null)
###
db = db.getSiblingDB('__DB__'); db.c.updateOne('x', { $set: { a: 1 } })
###
db = db.getSiblingDB('__DB__'); db.c.updateOne({ _id: 1 }, { $set: { a: 1 } }, { let: { x: 1 }, comment: 5, collation: { locale: 'en' }, maxTimeMS: 100 })
###
db = db.getSiblingDB('__DB__'); db.c.update({ _id: 1 })
###
db = db.getSiblingDB('__DB__'); db.c.replaceOne({ _id: 1 }, { _id: 2 }, { upsert: true })
###
db = db.getSiblingDB('__DB__'); db.c.deleteOne({}, { hint: 'nope' })
###
db = db.getSiblingDB('__DB__'); db.c.deleteMany()
###
db = db.getSiblingDB('__DB__'); db.c.remove({ _id: 1 }, { justOne: true, collation: { locale: 'en' } })
###
db = db.getSiblingDB('__DB__'); db.c.findOneAndUpdate({ _id: 1 }, { $set: { a: 1 } }, { rawResult: true, upsert: true }).value
###
db = db.getSiblingDB('__DB__'); db.c.findOneAndUpdate({ _id: 1 }, { $set: { a: 1 } }, { returnNewDocument: 'x' })
###
db = db.getSiblingDB('__DB__'); db.c.findOneAndDelete()
###
db = db.getSiblingDB('__DB__'); db.c.findOne(5)
###
db = db.getSiblingDB('__DB__'); db.c.countDocuments({ $where: '1' })
###
db = db.getSiblingDB('__DB__'); db.c.distinct(5)
###
db = db.getSiblingDB('__DB__'); Object.prototype.leak = 'x'; db.c.insertOne({ _id: 1 }); print(EJSON.stringify(db.c.findOne())); db.c.find()
###
db = db.getSiblingDB('__DB__'); db.c.find({ a: { $foo: 1 } })
###
db = db.getSiblingDB('__DB__'); db.c.insertOne({ _id: 1, w: [new Number(5), new String('a'), new Boolean(true)] }); db.c.findOne()
###
db = db.getSiblingDB('__DB__'); try { db.c.insertMany([{ _id: 1 }, { _id: 1 }]) } catch (e) { print(Object.keys(e), e.name, e.code, e.result, e.writeErrors) }
###
db = db.getSiblingDB('__DB__'); db.c.countDocuments({ a: { $near: [1, 1] } })
###
db = db.getSiblingDB('__DB__'); db.c.count({ a: 1 }) 
###
db = db.getSiblingDB('__DB__'); db.c.insert({ _id: 1 })
###
db = db.getSiblingDB('__DB__'); db.c.insertMany([{ _id: 1 }, { _id: 2 }]); var p = db.c.findOne({ _id: 1 }); p instanceof Promise
###
db = db.getSiblingDB('__DB__'); try { db.c.updateOne({ _id: 1 }, { $set: { _id: 2 } }, { upsert: true }) } catch (e) { print(e.name, e.code, e.codeName, e.message) }
###
db = db.getSiblingDB('__DB__'); try { db.c.insertOne({ _id: 1 }); db.c.insertOne({ _id: 1 }) } catch (e) { e }
###
db = db.getSiblingDB('__DB__'); try { db.c.insertOne({ _id: 1 }, { writeConcern: { w: 50, wtimeout: 50 } }) } catch (e) { print(e.name, e.code, e.message); print(e.result) }
###
db = db.getSiblingDB('__DB__'); try { db.c.insertMany([{ _id: 1 }], { writeConcern: { w: 50, wtimeout: 50 } }) } catch (e) { print(e.name, e.code, e.message); print(e.result) }
###
db = db.getSiblingDB('__DB__'); db.c.updateOne({ _id: 1 }, { $set: { a: 1 } }, { writeConcern: { w: 'nope' } })
###
db = db.getSiblingDB('__DB__'); db.c.insertOne({ _id: 1, a: [1, 2, 3] }); db.c.updateOne({ _id: 1 }, { $push: { a: { $each: [4], $slice: -2 } } }); db.c.findOne()
###
db = db.getSiblingDB('__DB__'); db.c.count({ a: 1 }, { limit: 'x' })
###
db = db.getSiblingDB('__DB__'); db.c.countDocuments(5)
###
db = db.getSiblingDB('__DB__'); db.c.updateOne({ _id: 1 }, { $set: { a: 1 } }, { upsert: true, arrayFilters: [{ 'x.a': 1 }] })
###
db = db.getSiblingDB('__DB__'); db.c.insertOne({ _id: 1, a: { $ref: 'x', $id: 5, $db: 'd', extra: 1 } }); var d = db.c.findOne(); [d, typeof d.a.$id, d.a.constructor.name]
###
db = db.getSiblingDB('__DB__'); db.c.insertOne({ _id: 1, s: '\ud800x' }); db.c.findOne().s.charCodeAt(0)
###
db = db.getSiblingDB('__DB__'); db.c.deleteOne({}, { maxTimeMS: -1 })
