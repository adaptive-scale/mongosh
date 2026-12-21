const c = db.getSiblingDB("__DB__").deep;
const root = {};
let node = root;
for (let depth = 0; depth < 500; depth++) {
  node.child = {};
  node = node.child;
}
try {
  print("inserted", c.insertOne({_id: 1, root}).acknowledged);
} catch (error) {
  print(error.name);
}
print("stored", c.countDocuments());
###
const c = db.getSiblingDB("__DB__").mixed;
const root = {};
let node = root;
for (let depth = 0; depth < 300; depth++) {
  node.children = [{}, {depth}];
  node = node.children[0];
}
try {
  print("inserted", c.insertOne({_id: 1, root}).acknowledged);
} catch (error) {
  print(error.name);
}
print("stored", c.countDocuments());
###
const c = db.getSiblingDB("__DB__").large;
const numbers = Array.from({length: 20000}, (_, index) => index % 97);
const text = "abcdefgh".repeat(131072);
print(c.insertOne({_id: 1, numbers, text}).acknowledged);
const back = c.findOne({_id: 1});
print(back.numbers.length, back.numbers.reduce((sum, item) => sum + item, 0), back.text.length, back.text === text);
print(c.aggregate([{$unwind: "$numbers"}, {$group: {_id: null, sum: {$sum: "$numbers"}}}]).toArray()[0].sum);
