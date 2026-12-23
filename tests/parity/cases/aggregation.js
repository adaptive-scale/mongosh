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
###
const c = db.getSiblingDB("__DB__").c;
c.insertMany([
    {_id: 1, dept: "eng", name: "Alice", salary: 120, tags: ["a", "b"]}, {_id: 2, dept: "eng", name: "Bob", salary: 110, tags: []},
    {_id: 3, dept: "sales", name: "Frank", salary: 85, tags: ["c"]}, {_id: 4, dept: "sales", name: "Grace", salary: 90},
]);
for (const pipeline of [
    [{$match: {dept: "eng"}}, {$project: {name: 1, _id: 0}}, {$sort: {name: 1}}],
    [{$group: {_id: "$dept", total: {$sum: "$salary"}, average: {$avg: "$salary"}, count: {$sum: 1}}}, {$sort: {_id: 1}}],
    [{$sort: {salary: -1}}, {$skip: 1}, {$limit: 1}],
    [{$match: {salary: {$gte: 90}}}, {$count: "matched"}],
    [{$unwind: {path: "$tags", preserveNullAndEmptyArrays: true}}, {$sort: {_id: 1, tags: 1}}, {$project: {tags: 1}}],
    [{$sortByCount: "$dept"}, {$sort: {_id: 1}}],
    [{$facet: {cheap: [{$match: {salary: {$lt: 100}}}, {$count: "n"}], all: [{$count: "n"}]}}],
    [{$lookup: {from: "c", localField: "dept", foreignField: "dept", as: "peers"}}, {$match: {_id: 1}}, {$project: {n: {$size: "$peers"}}}],
]) print(c.aggregate(pipeline).toArray());
