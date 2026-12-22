// Query getters return a different value when read again during serialization.
const d = db.getSiblingDB("__DB__");
const c = d.c;
c.insertMany([{_id: 1, value: {x: 42}}, {_id: 2, value: {x: 999}}]);
let reads = 0;
const filter = {value: {get x() { return ++reads === 1 ? 42 : 999; }}};
d.setProfilingLevel(2);
try {
    const cursor = c.find(filter, {}, {comment: "getter filter"});
    print("at construction", reads);
    print("matched", cursor.toArray().map(doc => doc._id), "reads", reads);
    const {command} = d.system.profile.findOne({"command.find": "c", "command.comment": "getter filter"});
    print("filter on wire", command.filter);
    let updateReads = 0;
    let setReads = 0;
    const updated = c.updateOne({get ["value.x"]() { return ++updateReads === 1 ? 42 : 999; }},
        {$set: {get y() { return ++setReads; }}});
    print("update reads", updateReads, setReads, updated.matchedCount);
    print("updated", c.find({y: {$exists: true}}).toArray().map(doc => [doc._id, doc.y]));
} finally {
    void d.setProfilingLevel(0);
}
###
// Insert and update getters each contribute their first value.
const c = db.getSiblingDB("__DB__").c;
let reads = 0;
const value = {get x() { return ++reads; }};
c.insertOne({_id: 1, value});
print(reads, c.findOne({_id: 1}).value);
c.updateOne({_id: 1}, {$set: {value}});
print(reads, c.findOne({_id: 1}).value);
###
const c = db.getSiblingDB("__DB__").c;
for (const [_id, value] of [[1, "\ud800x\udc00"], [2, "\ud800\ud800\udc00\udc00"]]) {
    print("stringify", _id, JSON.stringify(value), EJSON.stringify(value));
    print("acknowledged", _id, c.insertOne({_id, value}).acknowledged);
    const stored = c.findOne({_id});
    print("stored code points", _id, Array.from(stored.value, char => char.codePointAt(0)));
}
###
// Throwing Proxy traps and throwing ordinary getters have distinct error paths.
const c = db.getSiblingDB("__DB__").c;
try {
    c.insertOne({_id: 1, value: {get x() { throw new Error("getter failure"); }}});
} catch (error) {
    print("caught getter", error.message);
}
print("after getter", c.countDocuments());
try {
    c.insertOne({_id: 2, value: new Proxy({x: 1}, {
        get(target, key) {
            if (key === "x") throw new Error("proxy failure");
            return Reflect.get(target, key);
        },
    })});
} catch (error) {
    print("caught proxy", error.message);
}
print("after proxy", c.countDocuments());
###
const c = db.getSiblingDB("__DB__").c;
c.insertOne({_id: 1, value: /sample/im});
const values = [c.findOne({_id: 1}).value, c.aggregate([{$match: {_id: 1}}]).next().value];
for (const value of values) {
    print(value instanceof RegExp, value.constructor === RegExp, value.test("SAMPLE"), EJSON.stringify(value));
}
print("BSON regex count", c.countDocuments({value: {$type: "regex"}}));
print("reinserted", c.insertOne({_id: 2, value: values[0]}).acknowledged, c.countDocuments({value: {$type: "regex"}}));
###
const c = db.getSiblingDB("__DB__").c;
const bytes = new Uint8Array([0, 1, 2, 3, 4, 5]);
c.insertOne({_id: 1, subarray: bytes.subarray(2, 5), view: new DataView(bytes.buffer, 2, 3)});
print(EJSON.stringify(c.findOne({_id: 1})));
###
const c = db.getSiblingDB("__DB__").c;
const value = {before: 1, toBSON() { return {after: 2}; }, toJSON() { return {json: 3}; }};
c.insertOne({_id: 1, value});
print(c.find({value}).toArray());
c.updateOne({_id: 1}, {$set: {value}});
print(c.findOne({_id: 1}).value, JSON.stringify(value));
###
const c = db.getSiblingDB("__DB__").c;
try {
    const value = new Proxy({x: 1}, {get() { throw new TypeError("proxy trap failure"); }});
    c.insertOne({_id: 1, value});
} catch (error) {
    print("caught", error.name, error.message);
}
print("stored", c.countDocuments());
###
const c = db.getSiblingDB("__DB__").c;
function probe(label, callback) {
    try {
        callback();
    } catch (error) {
        print(label, "outer catch", error.name, error.message);
    }
}
probe("throwing Proxy", function () {
    const value = new Proxy({x: 1}, {get() { throw new TypeError("proxy trap failure"); }});
    try {
        const result = c.insertOne({_id: 1, value});
        print("acknowledged", result.acknowledged);
    } catch (error) {
        print("inner catch", error.name, error.message);
    }
    print("continued", c.countDocuments());
});
print("stored", c.countDocuments());
###
const c = db.getSiblingDB("__DB__").c;
const root = {};
const list = root.items = [];
list.push({link: list});
for (const formatter of [JSON, EJSON]) {
    try {
        formatter.stringify(root);
    } catch (error) {
        print(error.name);
        print(error.message);
    }
}
try {
    c.insertOne(root);
} catch (error) {
    print(error.name, error.message);
}
print("stored", c.countDocuments());
