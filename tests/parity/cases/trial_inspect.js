console.table([{name: "one", value: 1}, {name: "two", value: 2}]);
console.table([{name: "前🧋", extra: true}, {value: 2}], ["value", "name", "missing"]);
console.table([, "sparse", {count: null}]);
console.table(new Map([["key", {value: 2}]]));
try { console.table([{name: "one"}], "name"); }
catch (error) { print(error.name, error.code); }
###
console.assert(true, "hidden");
console.assert(false, "trial assertion");
console.assert(false);
console.assert(false, 123, {value: 1});
console.assert(false, "%s = %d", "n", 2);
###
console.count("trial");
console.count("trial");
print("reset return", typeof console.countReset("trial"));
console.count("trial");
print("unknown reset return", typeof console.countReset("unknown"));
###
console.timeEnd("unknown");
console.timeLog("unknown");
print("time return", typeof console.time("trial"));
###
const timeout = setTimeout(() => {}, 60000);
const interval = setInterval(() => {}, 60000);
const immediate = setImmediate(() => {});
for (const [label, handle] of [
  ["timeout", timeout],
  ["interval", interval],
  ["immediate", immediate],
]) {
  print(label, typeof handle, typeof handle.ref, typeof handle.unref);
}
clearTimeout(timeout);
clearInterval(interval);
clearImmediate(immediate);
###
const value = {present: 1};
Object.defineProperty(value, "throws", {
  enumerable: true,
  get() {
    throw new Error("property access");
  },
});
print(value);
try {
  print(EJSON.stringify(value));
} catch (error) {
  print(error.message);
}
###
const shared = {"ключ☃": "значение☃", "tab\tkey": "a\tb\nc"};
const value = {one: shared, two: shared};
value.self = value;
print(value);
