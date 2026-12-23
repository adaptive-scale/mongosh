// Native compatibility wrappers expose the same arity as their public APIs.
for (const fn of [atob, btoa, setTimeout, setInterval, setImmediate, clearTimeout, clearInterval, clearImmediate]) {
    print(fn.length);
}
###
for (const [label, value] of [
    ["assert", typeof assert], ["sp", typeof sp], ["history", typeof history],
    ["writer error", typeof MongoshAsyncWriterError], ["TextEncoder", typeof TextEncoder],
    ["ReadableStream", typeof ReadableStream], ["WebAssembly", typeof WebAssembly],
    ["fetch", typeof fetch], ["TypedArray", typeof TypedArray],
    ["connect.prototype", Object.hasOwn(connect, "prototype")]
]) {
    print(label, value);
}
###
const previous = config.get("inspectDepth");
config.set("inspectDepth", 13);
for (const [label, run] of [
    ["config.get", () => config.get(1)],
    ["config.reset", () => config.reset(false)],
    ["config.set", () => config.set(null, 2)],
    ["missing key", () => config.get()]
]) {
    try {
        print(label, typeof run());
    } catch (error) {
        print(label, error.name, error.message);
    }
}
print("unchanged", config.get("inspectDepth"));
print(config.reset("inspectDepth"), config.get("inspectDepth"));
void config.set("inspectDepth", previous);
###
print("apply", typeof help.apply);
print("title", help.help);
print("topics", typeof help("find"), typeof help("missing topic"));
const attributes = help().attr;
print("attributes", attributes.length, attributes.slice(0, 2).map(attribute => typeof attribute.name));
const findHelp = db.c.find.help();
print("find flags", findHelp.returnsPromise, findHelp.apiVersions ?? null);
###
try { print("snippet", typeof snippet()); }
catch (error) { print("snippet", error.name, error.code); }
###
for (const [label, documented] of [["print", print], ["connect", connect]]) {
    const help = documented.help;
    const details = help();
    print(label, help.help, details.help, details.attr[0].description, details.docs ?? null);
    print(help);
}
print("shell title", help.help);
###
// The help lists the methods in the order of their classes.
const collection = db.c;
const bulk = collection.initializeOrderedBulkOp();
// mongo-sh describes these as well, or does not have them.
const others = [
    "toJSON", "connect", "setSlaveOk", "use", "show", "cloneDatabase", "cloneCollection", "copyDatabase",
    "batchSize", "close", "explain", "forEach", "isClosed", "isExhausted", "itcount", "map", "maxTimeMS",
    "objsLeftInBatch", "pretty", "projection", "skip", "sort", "toArray", "tryNext"
];
for (const [name, value] of Object.entries({
    db, collection, bulk, rs, sh, mongo: db.getMongo(), found: bulk.find({}), cursor: collection.find()
})) {
    print(name, value.help().attr.map(method => method.name).filter(method => !others.includes(method)).join(" "));
}
for (const value of [collection.explain(), collection.getPlanCache()]) {
    print(value.help().attr.map(method => method.name).join(" "));
}
