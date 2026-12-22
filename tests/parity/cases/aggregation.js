db = db.getSiblingDB('__DB__'); db.c.aggregate()
###
db = db.getSiblingDB('__DB__'); db.c.insertMany([{ _id: 1, a: 1 }]); db.c.aggregate([]).project({ a: 1, _id: 0 }).skip(0).limit(2).toArray()
###
db = db.getSiblingDB('__DB__'); db.c.aggregate([], { cursor: 5 })
###
db = db.getSiblingDB('__DB__'); db.c.mapReduce(function () { emit(1, 1) }, function () { return 1 }, {})
###
db = db.getSiblingDB('__DB__'); db.c.insertOne({ a: 1 }); db.c.mapReduce('function () { emit(1, 1) }', 'function () { return 1 }', { out: { inline: 1 }, finalize: function (k, v) { return v + 1 }, query: { a: 1 }, scope: { z: 1 } })
###
db = db.getSiblingDB('__DB__'); db.c.aggregate([{ $sort: { a: 'x' } }])
###
db = db.getSiblingDB('__DB__'); db.c.aggregate([{}])
###
db = db.getSiblingDB('__DB__'); db.c.aggregate('x')
###
db = db.getSiblingDB('__DB__'); db.c.aggregate(null)
###
db = db.getSiblingDB('__DB__'); db.c.aggregate([{ $lookup: { from: 'd', localField: 'a', foreignField: 'b', as: 'x' } }]).toArray()
###
db = db.getSiblingDB('__DB__'); db.c.aggregate([{ $geoNear: {} }])
###
db = db.getSiblingDB('__DB__'); db.c.aggregate([{ $collStats: { count: {} } }]).toArray()
###
db = db.getSiblingDB('__DB__'); db.c.insertOne({ _id: 1 }); db.c.aggregate([{ $sample: { size: 1 } }])
###
db = db.getSiblingDB('__DB__'); db.c.aggregate([{ $group: { _id: 1, x: { $accumulator: { init: function () { return 0 }, accumulate: function (s) { return s + 1 }, accumulateArgs: [], merge: function (a, b) { return a + b }, lang: 'js' } } } }]).toArray()
