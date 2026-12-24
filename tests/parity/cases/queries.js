const d = db.getSiblingDB("__DB__");
d.orders.insertMany([{_id: 1, sku: "a", qty: 3}, {_id: 2, sku: "b", qty: 8}]);
d.inventory.insertMany([{_id: "a", stock: 5}, {_id: "b", stock: 7}, {_id: "c", stock: 10}]);
print(d.orders.aggregate([
    {$lookup: {
        from: "inventory", let: {sku: "$sku", qty: "$qty"},
        pipeline: [{$match: {$expr: {$and: [{$eq: ["$_id", "$$sku"]}, {$gte: ["$stock", "$$qty"]}]}}}],
        as: "available",
    }},
    {$facet: {
        available: [{$match: {"available.0": {$exists: true}}}, {$sort: {_id: 1}}, {$project: {sku: 1}}],
        unavailable: [{$match: {"available.0": {$exists: false}}}, {$sort: {_id: 1}}, {$project: {sku: 1}}],
    }},
]).toArray());
###
const c = db.getSiblingDB("__DB__").c;
c.insertMany([
    {_id: 1, linear: 2, carried: "a"}, {_id: 2, linear: null},
    {_id: 3, linear: 8, carried: "b"}, {_id: 4},
]);
print(c.aggregate([
    {$fill: {sortBy: {_id: 1}, output: {linear: {method: "linear"}, carried: {method: "locf"}}}},
    {$sort: {_id: 1}},
]).toArray());
###
const c = db.getSiblingDB("__DB__").c;
c.insertOne({_id: 1, groups: [
    {name: "a", entries: [{v: 1}, {v: 2}]},
    {name: "b", entries: [{v: 1}]},
]});
print(c.updateOne({_id: 1}, {$inc: {"groups.$[group].entries.$[entry].v": 10}}, {
    arrayFilters: [{"group.name": "a"}, {"entry.v": 1}],
}).modifiedCount);
print(c.findOne());
###
const c = db.getSiblingDB("__DB__").c;
const filter = {_id: 1, "profile.active": true, tags: {$in: ["x"]}, name: /^A/};
print(c.updateOne(filter, {$setOnInsert: {created: true}}, {upsert: true}).upsertedId);
const stored = c.findOne();
print(Object.fromEntries(Object.keys(stored).sort().map(key => [key, stored[key]])));
###
const c = db.getSiblingDB("__DB__").c;
c.insertMany([{_id: 1, key: "Item 10"}, {_id: 2, key: "item 2"}, {_id: 3, key: "ITEM 2"}]);
const collation = {locale: "en", strength: 2, numericOrdering: true};
print(c.find().collation(collation).sort({key: 1, _id: 1}).toArray().map(doc => doc._id));
print(c.find({key: "item 2"}).collation(collation).sort({_id: 1}).toArray().map(doc => doc._id));
print("distinct", c.distinct("key", {}, {collation}).length);
print("group sizes", c.aggregate([{$group: {_id: "$key", count: {$sum: 1}}}, {$sort: {count: 1}}],
    {collation}).toArray().map(doc => doc.count));
try {
    c.find().collation({locale: "en", numeric: true}).toArray();
} catch (error) {
    print(error.name, error.code);
}
###
const c = db.getSiblingDB("__DB__").c;
c.createIndex({body: "text"}, {default_language: "spanish"});
c.insertMany([
    {_id: 1, body: "las casas verdes"},
    {_id: 2, body: "la casa azul"},
    {_id: 3, body: "verdes casas"},
]);
for (const search of ["casa", '"casas verdes"', "casa -azul"]) {
    print(search, c.find({$text: {$search: search}}).sort({_id: 1}).toArray().map(doc => doc._id));
}
###
const c = db.getSiblingDB("__DB__").c;
c.insertMany([{_id: 1, value: 1, active: true}, {_id: 2, value: 1, active: false}]);
c.createIndex({value: 1}, {name: "partial", partialFilterExpression: {active: true}});
c.createIndex({"$**": 1}, {name: "wildcard"});
c.hideIndex("wildcard");
print(c.getIndexes().filter(index => index.name !== "_id_")
    .map(index => [index.name, !!index.hidden, !!index.partialFilterExpression]));
print(c.find({active: true, value: 1}).hint("partial").toArray());
try {
    c.find({active: true}).hint("wildcard").toArray();
} catch (error) {
    print(error.name, error.code);
}
