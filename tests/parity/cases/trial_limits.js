const c = db.getSiblingDB("__DB__").deep;
for (const limit of [179, 180, 500]) {
  let root = {};
  for (let depth = 0; depth < limit; depth++) root = {child: root};
  try {
    print(limit, c.insertOne({_id: limit, root}).acknowledged);
  } catch (error) {
    print(limit, error.name, error.code);
  }
}
print("stored", c.find({}, {_id: 1}).toArray().map(doc => doc._id));
###
const c = db.getSiblingDB("__DB__").mixed;
for (const limit of [89, 90, 300]) {
  let root = {};
  for (let depth = 0; depth < limit; depth++) root = {children: [root, {depth}]};
  try {
    print(limit, c.insertOne({_id: limit, root}).acknowledged);
  } catch (error) {
    print(limit, error.name, error.code);
  }
}
print("stored", c.find({}, {_id: 1}).toArray().map(doc => doc._id));
###
const c = db.getSiblingDB("__DB__").large;
const numbers = Array.from({length: 20000}, (_, index) => index % 97);
const text = "abcdefgh".repeat(131072);
print(c.insertOne({_id: 1, numbers, text}).acknowledged);
const back = c.findOne({_id: 1});
print(back.numbers.length, back.numbers.reduce((sum, item) => sum + item, 0), back.text.length, back.text === text);
print(c.aggregate([{$unwind: "$numbers"}, {$group: {_id: null, sum: {$sum: "$numbers"}}}]).toArray()[0].sum);
