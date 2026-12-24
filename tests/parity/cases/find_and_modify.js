const c = db.getSiblingDB("__DB__").c;
c.insertMany([
    {_id: 1, name: "Alice", score: 10, city: "NYC"}, {_id: 2, name: "Bob", score: 20, city: "LA"},
    {_id: 3, name: "Charlie", score: 30, city: "NYC"}, {_id: 4, name: "Diana", score: 15, city: "LA"},
]);
print(c.findOneAndUpdate({name: "Alice"}, {$set: {score: 99}}));
print(c.findOneAndUpdate({name: "Alice"}, {$inc: {score: 1}}, {returnDocument: "after"}));
print(c.findOneAndUpdate({city: "NYC"}, {$set: {tagged: true}}, {sort: {score: 1}, returnDocument: "after"}));
print(c.findOneAndUpdate({name: "Bob"}, {$inc: {score: 1}}, {projection: {score: 1, _id: 0}, returnDocument: "after"}));
print(c.findOneAndUpdate({name: "nobody"}, {$set: {x: 1}}));
print(c.findOneAndUpdate({_id: 5}, {$set: {name: "Zara"}}, {upsert: true}));
print(c.findOneAndUpdate({_id: 6}, {$set: {name: "Yuri"}}, {upsert: true, returnDocument: "after"}));
print(c.findOneAndReplace({name: "Diana"}, {name: "Diana", city: "SF"}));
print(c.findOneAndReplace({name: "Diana"}, {name: "Diana", score: 200}, {returnDocument: "after"}));
print(c.findOneAndReplace({_id: 7}, {name: "Frank"}, {upsert: true, returnDocument: "after"}));
print(c.findOneAndDelete({}, {sort: {score: -1}}));
print(c.findOneAndDelete({name: "Bob"}, {projection: {name: 1, _id: 0}}));
print(c.findAndModify({query: {name: "Alice"}, update: {$set: {status: "done"}}, new: true}));
print(c.findAndModify({query: {name: "Alice"}, remove: true, fields: {status: 1}}));
try {
    c.findOneAndUpdate({_id: 3}, {$set: {unexpected: true}}, {writeConcern: "majority"});
} catch (error) {
    print(error.name, error.message);
}
print(c.find().sort({_id: 1}).toArray());
