db = db.getSiblingDB('__DB__'); db.c.insertOne({ _id: 1, a: Symbol('x'), b: () => 1, c: undefined, d: [undefined, () => 1, Symbol('q')] }); db.c.findOne()
###
db = db.getSiblingDB('__DB__'); db.c.insertOne({ _id: 1, a: { _bsontype: 'Long', x: 1 } })
###
db = db.getSiblingDB('__DB__'); db.c.insertOne({ _id: 1, a: { _bsontype: 'Foo' } })
###
db = db.getSiblingDB('__DB__'); db.c.insertOne({ _id: 1, a: { _bsontype: 'ObjectId', id: 'aaaaaaaaaaaa' } }); db.c.findOne()
