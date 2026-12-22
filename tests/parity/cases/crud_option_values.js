db = db.getSiblingDB('__DB__'); db.c.insertOne({ _id: null }); db.c.findOne()._id === null
###
db = db.getSiblingDB('__DB__'); db.c.insertMany([{ _id: null }, { _id: 1 }]); db.c.countDocuments({ _id: null })
###
db = db.getSiblingDB('__DB__'); db.c.updateOne({ _id: 1 }, { $set: { a: 1 } }, { upsert: 'yes' })
###
db.getSiblingDB('__DB__').c.find().returnKey('x').toArray()
###
db.getSiblingDB('__DB__').c.insertOne({ a: 'x'.repeat(17 * 1024 * 1024) })
