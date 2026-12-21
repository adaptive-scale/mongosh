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
for (const [label, run] of [
    ["config.get", () => config.get(1)],
    ["config.reset", () => config.reset(false)],
    ["snippet", () => snippet()]
]) {
    try {
        print(label, typeof run());
    } catch (error) {
        print(label, error.name, error.code);
    }
}
###
print("apply", typeof help.apply);
print("title", help.help);
print("topics", typeof help("find"), typeof help("missing topic"));
const attributes = help().attr;
print("attributes", attributes.length, attributes.slice(0, 2).map(attribute => typeof attribute.name));
const findHelp = db.c.find.help();
print("find flags", findHelp.returnsPromise, findHelp.apiVersions ?? null);
