const c = db.getSiblingDB("__DB__").c;
const serialized = EJSON.serialize({v: -0});
print("sign", Object.is(serialized.v, -0), Object.is(-0, -0));
print("canonical", EJSON.stringify({v: -0}, {relaxed: false}));
c.insertOne({_id: 1, v: serialized.v});
print(c.aggregate([{$project: {_id: 0, type: {$type: "$v"}}}]).toArray());
print(EJSON.stringify(c.findOne().v, {relaxed: false}));
###
const c = db.getSiblingDB("__DB__").c;
for (const value of [/a/g, /a/y, /a/i]) {
    try {
        c.insertOne({_id: value.flags, value});
        print(value.flags, "inserted");
    } catch (error) {
        print(value.flags, error.name, error.message);
    }
}
print(c.find().sort({_id: 1}).toArray());
###
const c = db.getSiblingDB("__DB__").c;
c.insertMany([{_id: 1, text: "a\nb"}, {_id: 2, text: "axb"}]);
for (const pattern of [/a.b/s, new BSONRegExp("a.b", "s")]) {
    print(c.find({text: pattern}).sort({_id: 1}).toArray().map(doc => doc._id));
}
###
const c = db.getSiblingDB("__DB__").c;
c.insertOne({_id: 1, pattern: new BSONRegExp("a", "ii")});
print(c.countDocuments());
try {
    print(c.findOne().pattern);
} catch (error) {
    print(error.name, error.message);
}
###
try {
    Decimal128.fromString("not-a-number");
} catch (error) {
    print(error.name, error.message);
}
###
const c = db.getSiblingDB("__DB__").c;
c.insertOne({_id: 1, value: Timestamp(10, 2)});
const value = c.findOne().value;
try {
    print(value.toDate());
} catch (error) {
    print(error.name, error.message);
}
###
const c = db.getSiblingDB("__DB__").c;
try {
    c.insertOne({_id: 1, value: new Map([[1, "a"]])});
    print("inserted");
} catch (error) {
    print(error.name, error.message);
}
print(c.find().toArray());
###
const c = db.getSiblingDB("__DB__").c;
c.insertOne({_id: 1, value: {"1": "a"}});
const filter = {value: new Map([[1, "a"]])};
for (const operation of [
    () => c.find(filter).toArray(),
    () => c.updateOne({...filter, _id: 2}, {$set: {upserted: true}}, {upsert: true}),
]) {
    try {
        print(operation());
    } catch (error) {
        print(error.name, error.message);
    }
}
print(c.find().sort({_id: 1}).toArray());
###
const c = db.getSiblingDB("__DB__").c;
const buffer = new ArrayBuffer(4);
new Uint8Array(buffer).set([0, 1, 2, 3]);
const empty = new ArrayBuffer(3);
buffer.extra = 42;
c.insertOne({_id: 1, empty, buffer, typed: new Uint8Array(buffer, 1, 2), view: new DataView(buffer)});
print(c.findOne());
print(c.aggregate([{$project: {
    _id: 0, empty: {$type: "$empty"}, buffer: {$type: "$buffer"}, typed: {$type: "$typed"}, view: {$type: "$view"},
}}]).toArray());
###
const uuid = "00000000-0000-4000-8000-000000000001";
const values = {
    constructed: new UUID(uuid),
    parsed: EJSON.parse(JSON.stringify({$uuid: uuid})),
    binary: BinData(0, "AQID"),
    binaryUuid: BinData(4, "AAAAAAAAQACAAAAAAAAAAQ=="),
};
const c = db.getSiblingDB("__DB__").c;
c.insertOne({_id: 1, value: values.constructed});
values.retrieved = c.findOne().value;
for (const [name, value] of Object.entries(values)) {
    print(name, value instanceof UUID, value instanceof Binary);
}
###
try {
    print(EJSON.parse('{"$binary":{"base64":"AQID","subType":"04"}}'));
} catch (error) {
    print(error.name, error.message);
}
###
const c = db.getSiblingDB("__DB__").c;
const invalid = new Date(NaN);
for (const options of [{}, {relaxed: false}, {legacy: true}]) {
    try {
        print(EJSON.stringify({invalid}, options));
    } catch (error) {
        print(error.name, error.message);
    }
}
c.insertOne({_id: 1, invalid});
print(c.findOne().invalid);
print(c.aggregate([{$project: {_id: 0, type: {$type: "$invalid"}, millis: {$toLong: "$invalid"}}}]).toArray());
###
const c = db.getSiblingDB("__DB__").c;
c.insertOne({_id: 1, doc: {a: 1}, array: [1], long: Long("42")});
const result = c.findOne();
for (const [name, value] of Object.entries({result, ...result})) {
    print(name, value instanceof Object);
}
###
const c = db.getSiblingDB("__DB__").c;
c.insertOne({_id: 1, 10: "ten", 2: "two", 1: "one", last: true});
print(Object.keys(c.findOne()));
print(c.aggregate([
    {$project: {_id: 0, wireKeys: {$map: {input: {$objectToArray: "$$ROOT"}, in: "$$this.k"}}}},
]).toArray());
###
const c = db.getSiblingDB("__DB__").c;
c.insertOne({_id: 1, undef: undefined, array: [undefined, 10n ** 40n], set: new Set([1])});
print(c.findOne());
