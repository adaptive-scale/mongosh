// Named the reported platform globals explicitly so missing bindings are visible across engines.
for (const names of [
    ["Blob", "File", "FormData", "Headers", "Request", "Response", "fetch"],
    ["TextEncoder", "TextDecoder", "TextEncoderStream", "TextDecoderStream", "CompressionStream", "DecompressionStream"],
    ["AbortController", "AbortSignal", "Event", "EventTarget", "MessageChannel", "MessagePort", "BroadcastChannel"],
    ["ReadableStream", "WritableStream", "TransformStream", "ReadableStreamDefaultReader", "ReadableStreamBYOBReader",
        "ReadableStreamBYOBRequest",
        "ReadableStreamDefaultController", "ReadableByteStreamController", "WritableStreamDefaultController",
        "WritableStreamDefaultWriter", "TransformStreamDefaultController", "ByteLengthQueuingStrategy", "CountQueuingStrategy"],
    ["Performance", "PerformanceEntry", "PerformanceMark", "PerformanceMeasure", "PerformanceObserver",
        "PerformanceObserverEntryList", "PerformanceResourceTiming", "performance", "Navigator", "navigator"],
    ["URL", "URLPattern", "URLSearchParams", "WebAssembly", "WebSocket", "structuredClone", "TypedArray", "Intl"],
    ["crypto", "Crypto", "SubtleCrypto", "CryptoKey", "DOMException", "CustomEvent", "CloseEvent", "MessageEvent", "Storage"],
]) {
    print(names.map(name => name + "=" + typeof globalThis[name]).join(" "));
}
###
// Enumerable global descriptors and candidate-specific helpers are observable in scripts.
for (const name of ["db", "Date", "atob", "btoa", "queueMicrotask", "rs", "sh", "history"]) {
    const descriptor = Object.getOwnPropertyDescriptor(globalThis, name);
    print(name, descriptor ? [descriptor.enumerable, descriptor.configurable, typeof descriptor.get] : null);
}
for (const name of ["InternalError", "cd", "pwd", "hostname", "tojson", "tojsononeline"]) {
    print(name, typeof globalThis[name]);
}
print("Math.sumPrecise", typeof Math.sumPrecise);
###
// Use stable public metadata rather than rendering help prose or private object keys.
const c = db.getSiblingDB("__DB__").c;
const streams = [c.find(), c.aggregate([]), c.watch()];
try {
    for (const [label, target, names] of [
        ["global", globalThis, ["print", "sleep", "load", "exit", "quit", "connect", "use", "show", "cls",
            "version", "it", "bsonsize", "Mongo", "DBQuery", "EJSON", "ISODate",
            "LegacyUUID", "LegacyJavaUUID", "LegacyCSharpUUID", "LegacyPythonUUID",
            "convertShardKeyToHashed", "disableTelemetry", "enableTelemetry", "isInteractive",
            "passwordPrompt", "printjson"]],
        ["prototype", Mongo, ["prototype"]],
        ["console", console, ["clear"]],
        ["db", c.getDB(), ["cloneCollection", "cloneDatabase", "copyDatabase"]],
        ["find", streams[0], ["maxScan", "disableBlockWarnings", "map", "forEach", "toArray"]],
        ["aggregate", streams[1], ["map", "forEach", "toArray", "disableBlockWarnings"]],
        ["change", streams[2], ["batchSize", "maxTimeMS", "objsLeftInBatch", "toArray", "tryNext",
            "disableBlockWarnings", "isExhausted"]],
        ["connection", db.getMongo(), ["setSlaveOk"]],
    ]) {
        for (const name of names) {
            const member = target[name];
            const help = member?.help;
            const result = typeof help === "function" ? member.help() : {};
            print(label + "." + name, JSON.stringify({
                type: typeof member, arity: typeof member === "function" ? member.length : null,
                help: typeof help, title: typeof help?.help,
                flags: [result?.returnsPromise ?? null, result?.apiVersions ?? null],
                keys: Object.keys(result ?? {}),
                attributes: result?.attr?.length ?? null,
                firstAttribute: Object.keys(result?.attr?.[0] ?? {}).sort()
            }));
        }
    }
} finally {
    for (const stream of streams) void stream.close();
}
###
// Capture the complete circular-object diagnostic in both serialization paths.
const object = {child: {}};
object.child.parent = object;
for (const [name, stringify] of [["EJSON", EJSON.stringify], ["JSON", JSON.stringify]]) {
    try {
        print(name, stringify(object));
    } catch (error) {
        print(name, error.name, JSON.stringify(error.message));
    }
}
###
// Invalid Date has different representations on the JSON, EJSON and database paths.
const invalid = new Date(NaN);
print("JSON", JSON.stringify({invalid}));
try {
    print("EJSON", EJSON.stringify({invalid}, {relaxed: false}));
} catch (error) {
    print("EJSON", error.name, error.message);
}
const c = db.getSiblingDB("__DB__").c;
c.insertOne({_id: 1, invalid});
print("stored", c.findOne().invalid.toISOString());
###
// Use the report's larger fractional-radix values and independent coercion overloads.
for (const value of [Long(123456789), Long.MAX_VALUE]) {
    print("radix", value.toString(2), value.toString(2.5));
}
for (const [label, make] of [
    ["repeated sign", () => Long.fromString("--5")],
    ["unsigned trim", () => Long.fromValue(" 5", true)],
    ["numeric bigint input", () => Long.fromBigInt(5)],
]) {
    try {
        print(label, make().toString());
    } catch (error) {
        print(label, error.name);
    }
}
###
// A malformed legacy UUID payload still needs type and length checks.
for (const subType of ["00", "03", "04"]) {
    try {
        const value = EJSON.parse(JSON.stringify({$binary: {base64: "AQID", subType}}));
        print(subType, value.constructor.name, value instanceof UUID, value.length());
    } catch (error) {
        print(subType, error.name, error.message);
    }
}
for (const method of ["isValid", "createFromHexString", "createFromBase64", "generate"]) {
    print("UUID." + method, typeof UUID[method]);
}
###
// BSON constructors don't all share the same invalid radix and rounding diagnostics.
for (const [label, make] of [
    ["decimal exponent", () => Decimal128.fromString("1E")],
    ["decimal overflow", () => Decimal128.fromString("1E+6145")],
    ["decimal underflow", () => Decimal128.fromString("1E-6177")],
    ["decimal inexact", () => Decimal128.fromString("1.2345678901234567890123456789012345")],
    ["long radix", () => Long.ONE.toString(37)],
    ["long null operand", () => Long.ONE.add(null)],
    ["BSON regex option", () => BSONRegExp("a", "q")],
]) {
    try {
        print(label, make().toString());
    } catch (error) {
        print(label, error.name, JSON.stringify(error.message));
    }
}
###
// Numeric ObjectId validity and legacy subtype aliases differ from their string controls.
for (const value of [12, "abcdefghijkl", "507f1f77bcf86cd799439011"]) {
    print(JSON.stringify(value), ObjectId.isValid(value));
}
for (const subtype of [-1, 256, 1.5, 128]) {
    try {
        print(subtype, BinData(subtype, "AA==").sub_type);
    } catch (error) {
        print(subtype, error.name);
    }
}
print("default subtype constant", typeof Binary.BSON_BINARY_SUBTYPE_DEFAULT);
