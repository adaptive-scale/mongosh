// Keep the two regressions separate from the broader surface checks.
print([
  setTimeout.length, clearTimeout.length, setInterval.length, clearInterval.length,
  setImmediate.length, clearImmediate.length, atob.length, btoa.length,
]);
###
try {
  print(typeof ISODate.prototype, Object.getOwnPropertyNames(ISODate.prototype).includes("constructor"));
} catch (error) {
  print(error.name);
}
###
const id = ObjectId("0123456789abcdef01234567");
for (const name of ["isCached", "serializeInto", "setFromBytes", "setFromHex"]) {
  print(name, typeof id[name], typeof ObjectId.prototype[name]);
}
print("cacheHexString", typeof ObjectId.cacheHexString);
if (typeof id.serializeInto === "function") {
  const bytes = new Uint8Array(16);
  print(id.serializeInto(bytes, 2), Array.from(bytes.slice(2, 14)).join(","));
}
###
print(typeof BSONRegExp.parseOptions);
if (typeof BSONRegExp.parseOptions === "function") {
  print(BSONRegExp.parseOptions("mi"));
}
###
for (const [name, ctor] of Object.entries({ObjectId, Long, Decimal128, Binary, BSONRegExp, DBRef, MinKey, MaxKey})) {
  const keys = ["platforms", "serverVersions", "topologies"];
  print(name, keys.map(key => typeof ctor.prototype[key]).join(","));
}
###
for (const [label, ctor, binary] of [
  ["MD5", MD5, MD5("00112233445566778899aabbccddeeff")],
  ["BinData", BinData, BinData(0, "AQI=")],
  ["HexData", HexData, HexData(0, "0102")],
  ["LegacyJavaUUID", LegacyJavaUUID, LegacyJavaUUID("00112233445566778899aabbccddeeff")],
  ["LegacyCSharpUUID", LegacyCSharpUUID, LegacyCSharpUUID("00112233445566778899aabbccddeeff")],
  ["LegacyPythonUUID", LegacyPythonUUID, LegacyPythonUUID("00112233445566778899aabbccddeeff")],
]) {
  const proto = Object.getPrototypeOf(binary);
  print(label, typeof binary.toString, typeof binary.toPackedBits, Object.hasOwn(proto, "toString"), typeof ctor.prototype?.toBits,
    binary.toString("hex"));
}
###
print("DBQuery.help", typeof DBQuery.help);
print("EJSON.help", typeof EJSON.help);
for (const [name, callable] of [
  ["use", use], ["show", show], ["print", print], ["load", load], ["connect", connect],
  ["bsonsize", bsonsize], ["sleep", sleep], ["ObjectId", ObjectId],
]) {
  print(name, typeof callable.help);
}
###
const mongo = db.getMongo();
print("connect", typeof mongo.connect, "platforms", typeof mongo.platforms);
print("shell method help", typeof mongo.help.help, typeof db.help.help);
###
const c = db.getSiblingDB("__DB__").c;
for (const [name, callable] of [
  ["aggregate", c.aggregate], ["find", c.find], ["findOne", c.findOne],
  ["insertOne", c.insertOne], ["getCollection", db.getCollection], ["Mongo", Mongo],
]) {
  print(name, callable.length);
}
###
print("Intl", typeof Intl);
if (typeof Intl !== "undefined") {
  print(new Intl.DateTimeFormat("en-US", {year: "numeric", month: "2-digit", day: "2-digit", timeZone: "UTC"})
    .format(new Date("2020-01-02T00:00:00Z")));
}
print((1234567.891).toLocaleString("en-US"));
print((1234.5).toLocaleString("en-US", {style: "currency", currency: "USD"}));
###
print("structuredClone", typeof structuredClone);
if (typeof structuredClone === "function") {
  const value = {map: new Map([["answer", 42]])};
  value.self = value;
  const copy = structuredClone(value);
  print(copy !== value, copy.self === copy, copy.map.get("answer"));
}
###
print(typeof URL, typeof URLSearchParams);
if (typeof URL === "function") {
  const url = new URL("/some path?name=a+b", "https://example.test");
  url.searchParams.append("name", "c+d");
  print(url.pathname, url.searchParams.getAll("name").join(","));
}
###
for (const name of ["fetch", "TextEncoder", "TextDecoder", "Blob", "crypto", "WebAssembly", "navigator"]) {
  print(name, typeof globalThis[name]);
}
if (typeof TextEncoder === "function" && typeof TextDecoder === "function") {
  const encoded = new TextEncoder().encode("é😀");
  print(encoded.length, new TextDecoder().decode(encoded));
}
###
print(typeof hostname, typeof pwd, typeof cd);
###
console.groupCollapsed?.("trial group");
print(typeof console.groupCollapsed, typeof console.dirxml);
console.groupEnd();
###
print(/(?<=prefix:)\p{Script=Greek}+/u.exec("prefix:αβ")[0]);
const token = /(?<word>[a-z]+)\s+\k<word>/i.exec("test TEST");
print(token.groups.word, /a.b/s.test("a\nb"));
print(Array.from("a1b22".matchAll(/\d+/g), match => match[0]));
###
const grouped = Object.groupBy([1, 2, 3, 4], item => item % 2 ? "odd" : "even");
print(Object.hasOwn(grouped, "odd"), grouped.odd, grouped.even);
print("a-b-a".replaceAll("a", "x"), [1, 2, 3].at(-1), (2n ** 54n + 1n).toString());
###
(async function () {
  const outcomes = await Promise.allSettled([Promise.resolve(20), Promise.reject("skipped")]);
  const first = await Promise.any([Promise.reject("skipped"), Promise.resolve(22)]);
  print(outcomes.map(outcome => outcome.status).join(","), outcomes[0].value + first);
})();
###
print("config defaults", typeof config.defaults);
if (config.defaults) {
  print(typeof config.defaults.inspectDepth, typeof config.defaults.historyLength);
  print("own", Object.hasOwn(config, "defaults"));
  print("defaults", JSON.stringify(config.defaults));
  const previous = config.get("displayBatchSize");
  config.defaults.displayBatchSize = 41;
  config.set("displayBatchSize", 31);
  config.reset("displayBatchSize");
  print("reset", config.get("displayBatchSize"));
  void config.set("displayBatchSize", previous);
}
