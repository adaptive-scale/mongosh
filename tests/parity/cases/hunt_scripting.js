db = db.getSiblingDB('__DB__'); db.c.insertMany([{ _id: 1 }, { _id: 2 }]); [...db.c.find()]
###
db = db.getSiblingDB('__DB__'); db.c.insertMany([{ _id: 1 }, { _id: 2 }]); Array.from(db.c.find())
###
db = db.getSiblingDB('__DB__'); db.c.insertMany([{ _id: 1 }, { _id: 2 }]); const [a, b] = db.c.find(); [a, b]
###
db = db.getSiblingDB('__DB__'); db.c.insertMany([{ _id: 1 }, { _id: 2 }]); new Set(db.c.find()).size
###
db = db.getSiblingDB('__DB__'); db.c.insertMany([{ _id: 1 }, { _id: 2 }]); Math.max(...db.c.find().map(d => d._id))
###
db = db.getSiblingDB('__DB__'); Object.keys(db.c)
###
JSON.stringify(db.getSiblingDB('__DB__').c).length
###
Object.keys = () => []; db.getSiblingDB('__DB__').c.insertOne({ _id: 1, a: 1 })
###
db = db.getSiblingDB('__DB__'); db.c.insertOne({ _id: 1, a: 5, b: 6 }); db.c.find({}, ['a']).toArray()
###
db = db.getSiblingDB('__DB__'); db.c.createIndex('a')
###
db = db.getSiblingDB('__DB__'); db.c.createIndex({ a: 'foo' })
###
db = db.getSiblingDB('__DB__'); db.createCollection('ts', { timeseries: { timeField: 't' } }); db.ts.insertOne({ t: new Date(0) }); Object.keys(db.ts.stats()).sort()
###
db.getSiblingDB('__DB__').stats('a')
###
db.getSiblingDB('__DB__').c.bulkWrite([{ insertOne: { document: { _id: 1 } } }, { foo: 1 }])
###
await 5
###
exit('4')
