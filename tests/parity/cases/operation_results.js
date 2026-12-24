// An unsupported per-operation session must not let a write escape an aborted transaction.
const d = db.getSiblingDB("__DB__");
d.createCollection("c");
const session = d.getMongo().startSession();
try {
    session.startTransaction();
    const inTransaction = session.getDatabase(d.getName()).c;
    inTransaction.insertOne({_id: 1});
    print("session control", inTransaction.countDocuments({_id: 1}), d.c.countDocuments({_id: 1}));
    try {
        print("per-operation insert", d.c.insertOne({_id: 2}, {session}).acknowledged);
    } catch (error) {
        print("per-operation insert", error.name, error.message);
    }
    print("outside before abort", d.c.countDocuments({_id: 2}));
    void session.abortTransaction();
    print("outside after abort", d.c.find().sort({_id: 1}).toArray());
} finally {
    void session.endSession();
}
for (const [label, options] of [
    ["undefined", {session: undefined}],
    ["null", {session: null}],
    ["false", {session: false}],
    ["inherited", Object.create({session})],
    ["non-enumerable", Object.defineProperty({}, "session", {value: session})],
]) {
    try {
        print(label, d.c.insertOne({_id: label}, options).acknowledged);
    } catch (error) {
        print(label, error.name, error.message);
    }
}
print("stored", d.c.find().sort({_id: 1}).toArray().map(doc => doc._id));
###
// Field names with an unpaired surrogate must remain readable after storage.
const c = db.getSiblingDB("__DB__").c;
const high = "\ud800x";
const low = "\udc00y";
const paired = "\ud83d\ude80";
print("insert", c.insertOne({
    _id: 1,
    [high]: 7,
    nested: [{[low]: 8, [paired]: 9}],
    map: new Map([[low, 10]]),
}).acknowledged);
const doc = c.findOne({[high]: 7});
print("read", Object.keys(doc), doc["\ufffdx"]);
print("nested", Object.keys(doc.nested[0]), doc.nested[0]["\ufffdy"], doc.nested[0][paired]);
print("map", Object.keys(doc.map), doc.map["\ufffdy"]);
print("update", c.updateOne({_id: 1}, {$set: {["nested.0." + low]: 11}}).modifiedCount);
print("updated", c.findOne({_id: 1}).nested[0]["\ufffdy"]);
try {
    c.insertOne({_id: 2, ["\ud800\0x"]: 12});
} catch (error) {
    print("null byte", error.name);
}
print("stored", c.countDocuments());
###
// Boolean and string explain options return a plan document and execution stats.
const c = db.getSiblingDB("__DB__").c;
c.insertOne({_id: 1});
for (const explain of [true, "executionStats"]) {
    const result = c.find({_id: 1}, {}, {explain});
    print(explain, "planner", !!result.queryPlanner, "returned", result.executionStats?.nReturned);
}
const one = c.findOne({_id: 1}, null, {explain: true});
print("findOne plan", one.command.limit, one.executionStats.nReturned);
const lazy = c.find({}, {}, {explain: false}).toArray();
print("lazy explain", lazy.length, !!lazy[0].queryPlanner, !!lazy[0].executionStats);
print("unchanged", c.find({}, {}, {explain: null}).toArray(), c.countDocuments());
###
// Explainable legacy write helpers expose ordered in the echoed command and do not write.
const c = db.getSiblingDB("__DB__").c;
c.insertOne({_id: 1, x: 0});
const explainable = c.explain("executionStats");
print("update", explainable.update({_id: 1}, {$set: {x: 1}}).command.ordered);
print("remove", explainable.remove({_id: 1}).command.ordered);
print("unordered update", explainable.update({_id: 1}, {$set: {x: 2}}, {ordered: false}).command.ordered);
print("unordered remove", explainable.remove({_id: 1}, {ordered: false}).command.ordered);
print("after", c.findOne());
###
// A duplicate insert in a mixed bulk reports IDs as well as successful counts and state.
const d = db.getSiblingDB("__DB__");
for (const ordered of [true, false]) {
    const c = d.getCollection("ordered_" + ordered);
    c.insertOne({_id: 1, hits: 0});
    try {
        c.bulkWrite([
            {updateOne: {filter: {_id: 1}, update: {$inc: {hits: 1}}}},
            {insertOne: {document: {_id: 2}}},
            {insertOne: {document: {_id: 1}}},
            {insertOne: {document: {_id: 3}}}
        ], {ordered});
    } catch (error) {
        print(ordered, error.code, error.writeErrors.map(item => item.index),
            error.result.insertedCount, error.result.insertedIds);
    }
    print("state", c.find().sort({_id: 1}).toArray());
}
for (const ordered of [true, false]) {
    const c = d.getCollection("inserts_" + ordered);
    c.insertOne({_id: 1});
    try {
        c.bulkWrite([2, 1, 3].map(_id => ({insertOne: {document: {_id}}})), {ordered});
    } catch (error) {
        print("inserts only", ordered, error.writeErrors.map(item => item.index),
            error.result.insertedCount, error.result.insertedIds);
    }
    print("ids", c.find().sort({_id: 1}).toArray().map(doc => doc._id));
}
###
// A duplicate in the second count-based batch keeps its original operation index.
const c = db.getSiblingDB("__DB__").c;
const boundary = 100000;
const ops = Array.from({length: boundary + 4}, (_, i) => ({
    insertOne: {document: {_id: i === boundary + 2 ? 0 : i}}
}));
try {
    c.bulkWrite(ops, {ordered: true});
} catch (error) {
    print(error.code, error.writeErrors.map(item => item.index), error.result.insertedCount);
}
print(c.countDocuments(), c.find({_id: {$gte: boundary}}).sort({_id: 1}).toArray());
###
// Skip/limit windows retain the same order as getMore across several batch sizes.
const c = db.getSiblingDB("__DB__").c;
c.insertMany(Array.from({length: 17}, (_, i) => ({_id: i, group: i % 3})));
const sort = {group: 1, _id: 1};
const ids = docs => docs.map(doc => doc._id).join(",");
const all = c.find().sort(sort).toArray();
for (const size of [1, 2, 7]) {
    const paged = [];
    for (let skip = 0; skip < all.length; skip += size) {
        paged.push(...c.aggregate([{$sort: sort}, {$skip: skip}, {$limit: size}]).toArray());
    }
    print(size, ids(c.find().sort(sort).batchSize(size).toArray()) === ids(all), ids(paged) === ids(all));
}
###
// An indexed case-insensitive query and a forced collection scan select the same documents.
const c = db.getSiblingDB("__DB__").c;
c.insertMany([{_id: 1, s: "Café"}, {_id: 2, s: "CAFE"}, {_id: 3, s: "tea"}]);
const collation = {locale: "en", strength: 1};
const query = () => c.find({s: "cafe"}).collation(collation).sort({_id: 1});
print("before", query().toArray().map(doc => doc._id));
c.createIndex({s: 1}, {name: "folded", collation});
print("indexed", query().hint("folded").toArray().map(doc => doc._id));
print("scan", query().hint({$natural: 1}).toArray().map(doc => doc._id));
###
// A cursor closed on the server after a nonempty first batch reports cursor-not-found.
const d = db.getSiblingDB("__DB__");
d.c.insertMany([{_id: 1}, {_id: 2}, {_id: 3}]);
const cursor = d.c.find().sort({_id: 1}).batchSize(1);
print("first", cursor.next()._id);
d.c.drop();
try {
    print("remaining", cursor.toArray());
} catch (error) {
    print(error.name, error.code ?? null);
}
###
// A tailable cursor without awaitData cannot accept maxTimeMS on getMore.
const d = db.getSiblingDB("__DB__");
d.createCollection("c", {capped: true, size: 8192});
d.c.insertOne({_id: 1});
const cursor = d.c.find({}, null, {tailable: true, maxAwaitTimeMS: 100});
try {
    print("first", cursor.tryNext()?._id);
    print("next", cursor.tryNext());
} catch (error) {
    print(error.name, error.code ?? null);
} finally {
    void cursor.close();
}
d.control.insertMany([{_id: 1}, {_id: 2}]);
for (const options of [{batchSize: 1, maxAwaitTimeMS: 100}, {batchSize: 1}]) {
    const cursor = d.control.find({}, null, {...options, sort: {_id: 1}});
    try {
        print("ordinary first", cursor.tryNext()?._id);
        print("ordinary next", cursor.tryNext()?._id);
    } catch (error) {
        print("ordinary error", error.name, error.code);
    } finally {
        void cursor.close();
    }
}
###
// Test the watch pipeline and cursor API without blocking on the stream.
const d = db.getSiblingDB("__DB__");
for (const target of [d, d.c]) {
    for (const pipeline of [1, true]) {
        try {
            const stream = target.watch(pipeline);
            print(typeof pipeline, stream.constructor.name);
            void stream.close();
        } catch (error) {
            print(typeof pipeline, error.name, error.code ?? null);
        }
    }
}
const stream = d.c.watch();
try {
    print("left", stream.objsLeftInBatch());
} catch (error) {
    print("left", error.name, error.code ?? null);
} finally {
    void stream.close();
}
###
// Calling advanceOperationTime without an argument on a fresh session is a no-op.
const session = db.getMongo().startSession();
try {
    try {
        session.advanceOperationTime();
        print("advanced", session.getOperationTime() ?? null);
        session.advanceOperationTime(Timestamp({t: 1, i: 1}));
        try { session.advanceOperationTime(); }
        catch (error) { print("after timestamp", error.name); }
        print("operation time", session.getOperationTime().t);
    } catch (error) {
        print(error.name);
    }
} finally {
    void session.endSession();
}
###
// Empty objects are valid inputs to the shard key hash helper.
const mongo = db.getMongo();
for (const value of [{}, {a: 1}]) {
    try {
        const hash = mongo.convertShardKeyToHashed(value);
        print(hash === undefined ? "undefined" : hash.toString());
    } catch (error) {
        print(error.name, error.code ?? null);
    }
}
###
// Retrieved RegExps retain their behavior and expose their realm through instanceof.
const c = db.getSiblingDB("__DB__").c;
c.insertMany([{_id: 1, re: /abc/mi}, {_id: 2, re: BSONRegExp("a.b", "s")}]);
for (const {re} of c.find().sort({_id: 1}).toArray()) {
    print(re.source, re.flags, re instanceof RegExp, Object.prototype.toString.call(re));
}
c.insertMany([{_id: 3, text: "ABC"}, {_id: 4, text: "a\nb"}]);
print("matches", c.find({text: /abc/im}).toArray().map(doc => doc._id));
###
// The change stream and an ordinary read expose the BSON type of the same stored Long.
const d = db.getSiblingDB("__DB__");
d.createCollection("c");
const stream = d.c.watch([], {maxAwaitTimeMS: 100});
try {
    print("initial", stream.tryNext());
    const values = ["-9007199254740993", "-9007199254740992", "9007199254740992", "9007199254740993"];
    d.c.insertOne({_id: 1, value: NumberLong("5"), nested: {values: values.map(v => Long(v))}});
    let event;
    for (let attempt = 0; attempt < 10 && !event; attempt++) event = stream.tryNext();
    const delivered = event?.fullDocument;
    const stored = d.c.findOne();
    print("event value", typeof delivered.value, EJSON.stringify(delivered.value, {relaxed: false}));
    print("stored value", typeof stored.value, EJSON.stringify(stored.value, {relaxed: false}));
    const types = doc => doc.nested.values.map(value => [typeof value, String(value)]);
    print("event boundaries", types(delivered));
    print("stored boundaries", types(stored));
} finally {
    void stream.close();
}
###
// changeStream modifiers still expose help even when the modifier call is rejected.
const stream = db.getSiblingDB("__DB__").c.watch();
try {
    for (const name of ["batchSize", "maxTimeMS"]) {
        const details = stream[name].help();
        print(name, details.attr[0].description);
        try { stream[name](2); }
        catch (error) { print(error.name, error.message); }
    }
    print("batch inspection help", typeof stream.objsLeftInBatch.help);
} finally {
    void stream.close();
}
###
// Cursor mapping validates callbacks at the same stage as the reference.
const c = db.getSiblingDB("__DB__").c;
c.insertOne({_id: 1});
for (const [label, cursor] of [["find", c.find()], ["aggregate", c.aggregate([])]]) {
    try {
        const mapped = cursor.map(7);
        print(label, "mapped");
        void mapped.toArray();
    } catch (error) {
        print(label, error.name, error.code ?? null);
    } finally {
        void cursor.close();
    }
}
const empty = c.find({_id: -1}).map(false);
print("empty mapped", empty.tryNext());
const unchanged = c.find().map(null);
print("null transform", unchanged.tryNext()?._id);
###
// Aggregation skip is available as a cursor modifier independently of the $skip stage.
const c = db.getSiblingDB("__DB__").c;
c.insertMany([{_id: 1}, {_id: 2}]);
try {
    print(c.aggregate([{$sort: {_id: 1}}]).skip(1).toArray().map(doc => doc._id));
} catch (error) {
    print(error.name, error.code ?? null);
}
###
// An empty command and a non-function transaction callback expose distinct errors.
const d = db.getSiblingDB("__DB__");
const session = d.getMongo().startSession();
try {
    for (const [label, run] of [
        ["command", () => d.runCommand({})],
        ["transaction", () => session.withTransaction(1)]
    ]) {
        try {
            print(label, run());
        } catch (error) {
            print(label, error.name, error.code ?? null);
        }
    }
    const c = session.getDatabase(d.getName()).recovery;
    session.withTransaction(() => c.insertOne({_id: 1}).acknowledged);
    print("stored after recovery", c.countDocuments());
} finally {
    void session.endSession();
}
###
// Map insertion rejects the value without committing a partial write.
const c = db.getSiblingDB("__DB__").c;
try {
    print("insert", c.insertOne({_id: 1, value: new Map([[1, "one"]])}).acknowledged);
} catch (error) {
    print("insert", error.name, error.code ?? null);
}
print("after", c.countDocuments());
###
const d = db.getSiblingDB("__DB__");
for (const target of [d, d.getMongo()]) {
    try {
        print(typeof target.setSlaveOk());
    } catch (error) {
        print(error.name, error.code ?? null);
    }
}
###
// Adding and removing an index changes the winning plan, with the original plan restored.
const c = db.getSiblingDB("__DB__").c;
c.insertMany(Array.from({length: 30}, (_, i) => ({_id: i, k: i % 3})));
const explain = () => c.find({k: 1}).explain("executionStats");
const usesIndex = plan => plan.stage === "IXSCAN" || (plan.inputStage && usesIndex(plan.inputStage)) || false;
const before = explain();
c.createIndex({k: 1}, {name: "k_1"});
const indexed = explain();
c.dropIndex("k_1");
const after = explain();
for (const plan of [before, indexed, after]) {
    const winning = plan.queryPlanner.winningPlan;
    print(usesIndex(winning.queryPlan ?? winning), plan.executionStats.nReturned);
}
print("cache key restored", before.queryPlanner.planCacheKey === after.queryPlanner.planCacheKey);
###
// Two distinct JS field names can encode to the same BSON field name.
const c = db.getSiblingDB("__DB__").c;
const source = "\ud800x";
const replacement = "\ufffdx";
print("insert", c.insertOne({_id: 1, [source]: 7, [replacement]: 8}).acknowledged);
print("read", c.findOne({_id: 1})[replacement]);
print("matching", c.countDocuments({[replacement]: 7}), c.countDocuments({[replacement]: 8}));
const ordered = c.aggregate([{$project: {fields: {$objectToArray: "$$ROOT"}}}]).next().fields;
print("normalized key count", ordered.filter(item => item.k === replacement).length);
const map = new Map([[source, 9], [replacement, 10]]);
c.insertOne({_id: 2, nested: map});
print("nested read", c.findOne({_id: 2}).nested[replacement]);
print("nested matching", c.countDocuments({["nested." + replacement]: 9}),
    c.countDocuments({["nested." + replacement]: 10}));
###
// Binary constructors and writes preserve their bytes and subtype across storage.
const c = db.getSiblingDB("__DB__").c;
const bytes = Binary.createFromHexString("000000", -1);
bytes.write(new Int8Array([5, 6]), 1);
const bits = Binary.fromBits([1, 0, 1]);
const packed = Binary.fromPackedBits(new Uint8Array([128]), 7);
const fields = [bytes, bits, packed];
print("inserted", c.insertOne({_id: 1, fields}).acknowledged);
const read = c.findOne({_id: 1});
print("hex", read.fields.map(binary => binary.toString("hex")));
print("subtypes", read.fields.map(binary => binary.sub_type));
print("EJSON", EJSON.stringify(read.fields) === EJSON.stringify(fields));
