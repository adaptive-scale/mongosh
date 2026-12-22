db = db.getSiblingDB('__DB__'); db.createView('v', 'c', []); db.v.getIndexes()
###
db = db.getSiblingDB('__DB__'); db.c.createIndex({ '$**': 1 }, { wildcardProjection: { a: 0 } }); db.c.getIndexes()
###
db = db.getSiblingDB('__DB__'); db.c.dropIndex('_id_')
###
db = db.getSiblingDB('__DB__'); db.c.insertOne({}); db.c.dropIndex(['a_1'])
###
db = db.getSiblingDB('__DB__'); db.c.createIndex({ a: 1 }); db.c.dropIndexes()
###
db = db.getSiblingDB('__DB__'); db.c.createIndex({ a: 1 }); db.c.totalIndexSize(1)
###
db = db.getSiblingDB('__DB__'); db.c.reIndex()
###
db = db.getSiblingDB('__DB__'); db.c.getPlanCache().list()
###
db = db.getSiblingDB('__DB__'); db.c.getSearchIndexes()
###
db = db.getSiblingDB('__DB__'); db.c.createSearchIndex({ definition: {} })
###
db = db.getSiblingDB('__DB__'); db.c.createIndexes([], {})
###
db = db.getSiblingDB('__DB__'); db.c.createIndexes([{ a: 1 }], {}, 5, 5)
###
db = db.getSiblingDB('__DB__'); db.c.dropIndex()
###
db = db.getSiblingDB('__DB__'); db.c.getPlanCache().clearPlansByQuery()
###
db = db.getSiblingDB('__DB__'); db.c.getPlanCache().list('x')
###
db = db.getSiblingDB('__DB__'); db.c.stats({ indexDetails: true, indexDetailsKey: 5 })
###
db = db.getSiblingDB('__DB__'); db.c.stats({ indexDetails: true, indexDetailsName: 5 })
###
db = db.getSiblingDB('__DB__'); db.c.insertOne({}); Object.keys(db.c.stats({ indexDetails: true, indexDetailsName: '_id_' }).indexDetails)
###
db = db.getSiblingDB('__DB__'); db.c.aggregate([{ $indexStats: {} }]).map(x => x.name).toArray()
###
db = db.getSiblingDB('__DB__'); db.c.createIndex({ '$**': 1 }); db.c.createIndex({ a: 1 }, { hidden: true, name: 'h' }); db.c.createIndex({ b: 'hashed' }); db.c.createIndex({ c: '2dsphere' }); db.c.createIndex({ d: 'text' }, { weights: { d: 3 } }); db.c.getIndexes()
###
db = db.getSiblingDB('__DB__'); db.c.createIndex({ a: 1 }); db.c.unhideIndex('nope')
###
db = db.getSiblingDB('__DB__'); db.c.createIndex({ a: 1 }); db.c.dropIndexes(['a_1', 'zz'])
###
db = db.getSiblingDB('__DB__'); db.c.createIndex({ a: 1 }); db.c.dropIndex({ a: -1 })
###
db = db.getSiblingDB('__DB__'); db.c.createIndex({ a: 1 }); db.c.createIndex({ a: 1 }, { unique: true })
###
db = db.getSiblingDB('__DB__'); db.c.stats({ indexDetails: true, scale: 0 })
###
db = db.getSiblingDB('__DB__'); db.c.insertOne({ _id: 1, g: { type: 'Point', coordinates: [1, 2] } }); db.c.createIndex({ g: '2dsphere' }); db.c.find({ g: { $near: { $geometry: { type: 'Point', coordinates: [1, 2] } } } }).toArray()
###
db = db.getSiblingDB('__DB__'); db.c.insertOne({ _id: 1 }); db.c.createIndex({ a: 1 }, {}, 'nope')
###
db = db.getSiblingDB('__DB__'); db.c.createIndex({ a: 1 }); db.c.dropIndex({ name: 'a_1' })
###
db = db.getSiblingDB('__DB__'); db.c.createIndex({ a: 1 }); db.c.hideIndex()
