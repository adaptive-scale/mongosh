// A cursor transform must resolve asynchronous results before returning them.
(async () => {
    const c = db.getSiblingDB("__DB__").c;
    c.insertMany([{_id: 1}, {_id: 2}, {_id: 3}]);
    print("sync", c.find().sort({_id: 1}).map(doc => doc._id * 2).toArray());
    const values = c.find().sort({_id: 1}).map(async doc => {
        await new Promise(resolve => setTimeout(resolve, 1));
        return doc._id * 2;
    }).toArray();
    print("async", JSON.stringify(await values));
    print("thenable", c.find().sort({_id: 1}).map(doc => ({
        then(resolve) { resolve(doc._id * 3); }
    })).toArray());
    const cursor = c.find().sort({_id: 1}).map(async doc => doc._id * 4);
    print("next and tryNext", await cursor.next(), await cursor.tryNext());
    print("sync chain", c.find().sort({_id: 1}).map(doc => doc._id * 2).map(n => n + 1).toArray());
})()
###
(async () => {
    const d = db.getSiblingDB("__DB__");
    d.c.insertMany([{_id: 1}, {_id: 2}]);
    const session = d.getMongo().startSession();
    const scoped = session.getDatabase(d.getName());
    const events = [];
    try {
        const result = scoped.c.find().sort({_id: 1}).batchSize(1).forEach(async doc => {
            events.push("start " + doc._id);
            await new Promise(resolve => setTimeout(resolve, 1));
            const read = scoped.c.findOne({_id: doc._id});
            scoped.side.insertOne({_id: read._id});
            events.push("end " + doc._id);
        });
        print("at return", typeof result, events.join(","), d.side.find().sort({_id: 1}).toArray().map(doc => doc._id));
        await result;
        print("after await", events.join(","), d.side.countDocuments());
    } finally {
        session.endSession();
    }
})()
###
// parity: async error diagnostic
print("before rejection");
void Promise.reject(new Error("unhandled parity rejection"));
print("after rejection");
###
(async () => {
    const c = db.getSiblingDB("__DB__").c;
    c.insertMany([{_id: 1}, {_id: 2}, {_id: 3}]);
    const cursor = c.find().sort({_id: 1}).batchSize(1);
    const results = await Promise.all([cursor.next(), cursor.next()]);
    print(results.map(doc => doc._id), cursor.next()._id, cursor.next());
})()
###
(async () => {
    const events = [];
    setTimeout(() => events.push("timer"), 0);
    queueMicrotask(() => events.push("microtask"));
    events.push("sync");
    await new Promise(resolve => setTimeout(resolve, 0));
    print(events.join(","));
})()
###
print(typeof AbortController, typeof AbortSignal, typeof AbortSignal === "undefined" ? "undefined" : typeof AbortSignal.timeout);
###
const rejected = Promise.reject(new Error("handled rejection"));
queueMicrotask(() => { void rejected.catch(error => print(error.message)); });
print("before handling");
"after handling";
###
// parity: async error diagnostic
print("before timer");
void setTimeout(() => {
    print("inside timer");
    throw new Error("uncaught timer callback");
}, 5);
"after scheduling";
###
// parity: async error diagnostic
void Promise.reject("primitive rejection");
###
(async () => {
    await new Promise(resolve => setTimeout(() => {
        try {
            throw new Error("caught timer callback");
        } catch (error) {
            print(error.message);
            resolve();
        }
    }, 5));
    print("continued");
})()
###
(async () => {
    const controller = new AbortController();
    const events = [];
    controller.signal.addEventListener("abort", event => events.push(event.type, event.target === controller.signal), {once: true});
    controller.signal.onabort = () => events.push("onabort");
    const combined = AbortSignal.any([controller.signal, new AbortController().signal]);
    const reason = new Error("custom reason");
    controller.abort(reason);
    controller.abort("ignored");
    let thrown;
    try { combined.throwIfAborted(); } catch (error) { thrown = error; }
    print("abort", controller.signal.aborted, combined.aborted, thrown === reason, events.join(","));
    const defaultSignal = AbortSignal.abort();
    print(defaultSignal.aborted, defaultSignal.reason.name, defaultSignal.reason.code);
    const timeout = AbortSignal.timeout(10);
    print("before timeout", timeout.aborted);
    await new Promise(resolve => setTimeout(resolve, 80));
    print("after timeout", timeout.aborted, timeout.reason.name, timeout.reason.code);
})()
###
const events = [];
process.nextTick(arg => {
    events.push(arg);
    process.nextTick(() => events.push("nested tick"));
}, "tick");
Promise.resolve().then(() => events.push("promise"));
events.push("sync");
setTimeout(() => print("nextTick order", events.join(",")), 20);
void 0;
###
const c = db.getSiblingDB("__DB__").c;
c.insertOne({_id: 1});
const signal = AbortSignal.abort("pre-aborted");
for (const [label, read] of [
    ["find", () => c.find({}, {}, {signal}).toArray()],
    ["findOne", () => c.findOne({}, {}, {signal})],
    ["aggregate", () => c.aggregate([], {signal}).toArray()],
    ["countDocuments", () => c.countDocuments({}, {signal})],
]) {
    try { print(label, read()); }
    catch (error) { print(label, error === signal.reason); }
}
const controller = new AbortController();
const cursor = c.find({}, {}, {signal: controller.signal});
print("before abort", cursor.hasNext());
controller.abort(new Error("after read"));
try { print(cursor.next()); }
catch (error) { print("after abort", error === controller.signal.reason, error.message); }
print("without signal", c.find().toArray().map(doc => doc._id));
###
const c = db.getSiblingDB("__DB__").c;
c.insertOne({_id: 1});
const controller = new AbortController();
const reason = new Error("cancel pending read");
setTimeout(() => controller.abort(reason), 150);
try {
    print(c.find({$where: "sleep(1000); return true"}, {}, {signal: controller.signal}).toArray());
} catch (error) {
    print("cancelled", controller.signal.aborted, error === reason);
}
print("next read", c.findOne({_id: 1})._id);
