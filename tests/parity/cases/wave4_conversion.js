// Query getters return a different value when read again during serialization.
const c = db.getSiblingDB("__DB__").c;
c.insertOne({_id: 1, value: {x: 42}});
let reads = 0;
const filter = {value: {get x() { return ++reads === 1 ? 42 : 999; }}};
print(c.find(filter).toArray().map(doc => doc._id), reads);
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
const value = "\ud800x\udc00";
print(JSON.stringify(value), EJSON.stringify(value));
try {
    print("acknowledged", c.insertOne({_id: 1, value}).acknowledged);
} catch (error) {
    print(error.name, error.message);
}
const stored = c.findOne({_id: 1});
print(stored ? Array.from(stored.value, char => char.codePointAt(0)) : null);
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
const stored = c.findOne({_id: 1}).value;
print(stored instanceof RegExp, EJSON.stringify(stored));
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
