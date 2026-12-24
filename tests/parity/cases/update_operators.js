const c = db.getSiblingDB("__DB__").c;
for (const update of [
    {$set: {score: 200, "addr.zip": "10002"}}, {$unset: {level: ""}}, {$inc: {score: 50, level: -2, added: 1}}, {$mul: {score: 3}},
    {$min: {score: 50, level: 9}}, {$max: {score: 50, level: 9}}, {$rename: {level: "rank"}},
    {$push: {tags: "d"}}, {$push: {tags: {$each: ["z", "y"], $position: 0, $slice: 4}}}, {$push: {tags: {$each: [], $sort: -1}}},
    {$pull: {tags: "b"}}, {$pull: {tags: {$in: ["a", "c"]}}}, {$pullAll: {tags: ["a"]}}, {$pop: {tags: 1}},
    {$addToSet: {tags: "a"}}, {$addToSet: {tags: {$each: ["a", "z"]}}}, {$bit: {level: {xor: 1}}}, {$set: {"tags.$[tag]": "B"}},
    {$set: {status: "active"}, $inc: {level: 2}}, {$setOnInsert: {created: true}}, {$set: {score: 100}},
    [{$set: {total: {$add: ["$score", "$level"]}}}, {$unset: "tags"}],
]) {
    c.replaceOne({_id: 1}, {score: 100, level: 5, tags: ["a", "b", "c"], addr: {city: "NYC", zip: "10001"}}, {upsert: true});
    const options = JSON.stringify(update).includes("$[tag]") ? {arrayFilters: [{tag: "b"}]} : {};
    const {matchedCount, modifiedCount} = c.updateOne({_id: 1}, update, options);
    print(update, matchedCount, modifiedCount, c.findOne());
}
