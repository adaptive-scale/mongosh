db = db.getSiblingDB('__DB__'); db.createCollection('v', { viewOn: 'c', pipeline: [{ $match: { a: 1 } }] }); db.createView('vv', 'v', []); db.getCollectionInfos().map(i => [i.name, i.type]).sort()
###
db = db.getSiblingDB('__DB__'); db.createView('v', 'c', []); db.v.insertOne({ a: 1 })
###
db = db.getSiblingDB('__DB__'); db.createView('v', 'c', []); db.v.stats()
###
db = db.getSiblingDB('__DB__'); db.createView('v')
###
db = db.getSiblingDB('__DB__'); db.c.insertOne({ _id: 1 }); db.c.renameCollection('d'); db.d.renameCollection('d')
###
db = db.getSiblingDB('__DB__'); db.c.insertOne({}); db.c.getShardDistribution()
###
db = db.getSiblingDB('__DB__'); db.getCollection('a..b').getFullName().endsWith('a..b')
###
db = db.getSiblingDB('__DB__'); db.c.analyzeShardKey({ a: 1 })
###
db = db.getSiblingDB('__DB__'); db.c.configureQueryAnalyzer({ mode: 'off' })
###
db = db.getSiblingDB('__DB__'); db.createCollection('c', { capped: true })
###
db = db.getSiblingDB('__DB__'); db.c.stats('x')
###
db = db.getSiblingDB('__DB__'); db.createView('v', 'c', [], { collation: { locale: 'fr' } }); db.getCollectionInfos({ name: 'v' })[0].options.collation.locale
###
db = db.getSiblingDB('__DB__'); db.getCollectionStats
###
db = db.getSiblingDB('__DB__'); db.c.x.y.z.getFullName() + db['a-b'].getName() + db['$cmd'].getName()
###
db = db.getSiblingDB('__DB__'); db.getCollection('a\0b')
###
db = db.getSiblingDB('__DB__'); db.createView('v', 'c', [{ $match: { a: 1 } }]); db.c.insertOne({ _id: 1, a: 1 }); db.createView('vv', 'v', [{ $project: { a: 1 } }]); print(db.vv.find().toArray()); db.vv.insertOne({ a: 1 })
###
db = db.getSiblingDB('__DB__'); db.createCollection('c', { validator: { $jsonSchema: { required: ['a'], properties: { a: { bsonType: 'int', minimum: 5 } } } } }); db.c.insertOne({ _id: 1, a: 2 })
###
db = db.getSiblingDB('__DB__'); db.createCollection()
###
db = db.getSiblingDB('__DB__'); db.createCollection('')
###
db = db.getSiblingDB('__DB__'); db.createCollection('$x')
###
db = db.getSiblingDB('__DB__'); db.ts.insertOne({ a: 1 }); db.createCollection('ts', { timeseries: { timeField: 't' } })
###
db = db.getSiblingDB('__DB__'); db.createCollection(5)
###
db = db.getSiblingDB('__DB__'); db.c.renameCollection()
###
db = db.getSiblingDB('__DB__'); db.c.renameCollection('')
###
db = db.getSiblingDB('__DB__'); db.c.getShardVersion()
###
db = db.getSiblingDB('__DB__'); db.c.isCapped()
###
db = db.getSiblingDB('__DB__'); db.c.convertToCapped()
###
db = db.getSiblingDB('__DB__'); db.c.totalSize(1)
###
db = db.getSiblingDB('__DB__'); db.createView('v', 'c', [], { collation: { locale: 'nope' } })
