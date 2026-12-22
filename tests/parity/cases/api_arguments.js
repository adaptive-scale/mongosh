db = db.getSiblingDB('__DB__'); db.c.insertMany([{ _id: 1, a: 2 }, { _id: 2, a: 1 }]); db.c.find().sort(new Map([['a', 'ascending']])).toArray()
###
db = db.getSiblingDB('__DB__'); db.c.find().addOption(16).toArray()
###
db = db.getSiblingDB('__DB__'); db.c.find().addOption(DBQuery.Option.partial).toArray()
###
db = db.getSiblingDB('__DB__'); db.c.find({}, {}, { tailable: 1, awaitData: 1, noCursorTimeout: 1, oplogReplay: 1, sort: { a: 1 }, foo: 5 }).toArray()
###
db = db.getSiblingDB('__DB__'); db.c.aggregate([], { background: true })
###
db = db.getSiblingDB('__DB__'); db.c.aggregate([], { batchSize: 'x' }).toArray()
###
db = db.getSiblingDB('__DB__'); db.c.aggregate([], { allowDiskUse: 'x' }).toArray()
###
db = db.getSiblingDB('__DB__'); db.c.insertOne({ a: 1 }); db.c.explain().mapReduce(function () { emit(1, 1) }, function () { return 1 }, { out: { inline: 1 } }).ok
###
db = db.getSiblingDB('__DB__'); db.c.mapReduce(function () { emit(1, 1) }, function () { return 1 })
###
db = db.getSiblingDB('__DB__'); db.c.createIndex(new Map([['z', 1], ['a', -1]])); db.c.getIndexes()[1].key
###
db = db.getSiblingDB('__DB__'); db.c.getPlanCache().clearPlansByQuery()
###
db = db.getSiblingDB('__DB__'); db.c.getPlanCache().list(5)
###
db = db.getSiblingDB('__DB__'); db.c.bulkWrite([[]])
###
db = db.getSiblingDB('__DB__'); db.c.bulkWrite([{ deleteOne: {} }])
###
db = db.getSiblingDB('__DB__'); db.c.bulkWrite([{ replaceOne: { filter: { _id: 1 }, replacement: { $set: { a: 1 } } } }])
###
db = db.getSiblingDB('__DB__'); var b = db.c.initializeOrderedBulkOp(); b.find({}).replaceOne({ $set: { a: 1 } })
###
db = db.getSiblingDB('__DB__'); db.createCollection('t', { timeseries: {} })
###
db = db.getSiblingDB('__DB__'); db.createCollection('t', { clusteredIndex: {} })
###
db = db.getSiblingDB('__DB__'); db.createCollection('t', { clusteredIndex: 5 })
###
db = db.getSiblingDB('__DB__'); db.sql('select 1')
###
db = db.getSiblingDB('__DB__'); db.sql()
###
db = db.getSiblingDB('__DB__'); db.setLogLevel('x')
###
db = db.getSiblingDB('__DB__'); db.createUser({ user: 'z', pwd: 'p', roles: [], passwordDigestor: 'client' })
###
db = db.getSiblingDB('__DB__'); db.createUser({ user: 'z', pwd: 'p', roles: [], passwordDigestor: 'foo' })
###
db = db.getSiblingDB('__DB__'); db.auth(1, 2)
###
db = db.getSiblingDB('__DB__'); db.getMongo().setWriteConcern()
###
db = db.getSiblingDB('__DB__'); var n = db.getName(); db.getMongo().bulkWrite([{ name: 'insertOne', namespace: n + '.c', document: 5 }])
###
db = db.getSiblingDB('__DB__'); var s = db.getMongo().startSession(); var n = 0; try { s.withTransaction(() => { n++; var e = new Error('t'); e.errorLabels = ['TransientTransactionError']; e.hasErrorLabel = l => l === 'TransientTransactionError' && n < 3; throw e }) } catch (e) { print(e.message) }; n
###
db = db.getSiblingDB('__DB__'); db.c.createIndexes({ a: 1 })
###
db = db.getSiblingDB('__DB__'); db.c.getPlanCache().help
###
db = db.getSiblingDB('__DB__'); db.c.bulkWrite([{ foo: 1 }])
###
db = db.getSiblingDB('__DB__'); db.c.compactStructuredEncryptionData()
###
db = db.getSiblingDB('__DB__'); db.getMongo().getClientEncryption()
###
db = db.getSiblingDB('__DB__'); db.getMongo().getKeyVault()
###
db = db.getSiblingDB('__DB__'); rs.add('x:1', { arbiterOnly: 1 })
###
db = db.getSiblingDB('__DB__'); db.dropDatabase('x')
