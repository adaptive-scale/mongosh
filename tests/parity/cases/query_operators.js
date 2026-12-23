const c = db.getSiblingDB("__DB__").c;
c.insertMany([
    {_id: "a", val: 10, active: true}, {_id: "b", val: 20, active: true, opt: "yes"}, {_id: "c", val: 30, active: false},
    {_id: "d", val: 40, active: true, opt: "no"}, {_id: "e", val: 50, active: false, opt: null},
]);
for (const filter of [
    {val: {$gt: 30}}, {val: {$gte: 30}}, {val: {$lt: 20}}, {val: {$lte: 20}}, {val: {$ne: 20}},
    {val: {$in: [10, 30, 50]}}, {val: {$nin: [10, 30, 50]}}, {val: {$gt: 10, $lt: 40}},
    {$and: [{val: {$gte: 20}}, {active: true}]}, {$or: [{val: 10}, {val: 50}]}, {$nor: [{val: 10}, {active: false}]},
    {val: {$not: {$gt: 30}}}, {opt: {$exists: true}}, {opt: {$exists: false}}, {opt: null}, {opt: {$type: "null"}},
    {val: {$mod: [20, 0]}}, {$expr: {$eq: ["$_id", "c"]}}, {$where: "this.val > 40"}, {_id: {$regex: "^[AB]", $options: "i"}},
    {_id: /^[^a-c]/},
]) print(filter, c.find(filter).sort({_id: 1}).toArray().map(doc => doc._id).join());
###
const c = db.getSiblingDB("__DB__").c;
c.insertMany([
    {_id: 1, nums: [1, 5, 10], tags: ["red", "blue"], addr: {city: "NYC", zip: "10001"}},
    {_id: 2, nums: [2, 3, 4], tags: ["green", "yellow"], addr: {city: "LA", zip: "90001"}},
    {_id: 3, nums: [20, 30], tags: ["red", "green"], addr: {city: "NYC", zip: "10002"}, a: {b: {c: {d: "deep"}}}},
]);
for (const filter of [
    {nums: {$elemMatch: {$gt: 3, $lt: 8}}}, {nums: {$size: 2}}, {"nums.0": 2}, {tags: "red"}, {tags: ["red", "green"]},
    {tags: {$all: ["green", "red"]}}, {"addr.city": "NYC"}, {addr: {zip: "10001", city: "NYC"}}, {"a.b.c.d": "deep"},
]) print(filter, c.find(filter).sort({_id: 1}).toArray().map(doc => doc._id).join());
print(c.find({tags: "green"}, {_id: 0, "tags.$": 1}).sort({_id: 1}).toArray());
print(c.distinct("tags", {"addr.city": "NYC"}));
