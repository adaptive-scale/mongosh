const value = new Proxy({x: 1, y: 2}, {
    ownKeys() { return ["x", "y"]; },
    getOwnPropertyDescriptor() { return {enumerable: true, configurable: true}; },
    get(target, key) { return key === "x" ? 42 : target[key]; },
});
try {
    print(Object.keys(value));
} catch (error) {
    print(error.name, error.message);
}
print(value);
###
const value = new Proxy({x: 1}, {
    ownKeys() { throw new Error("ownKeys trap"); },
});
try {
    print(value);
} catch (error) {
    print(error.name, error.message);
}
###
print(new Proxy([1, 2, 3], {}));
###
const value = String.fromCharCode(0xd800);
try {
    print(value);
} catch (error) {
    print(error.name, error.message);
}
print({value});
###
const value = {a: {b: {c: {d: 1}}}};
console.dir(value);
console.dir(value, {depth: 4});
###
const instant = ISODate("2000-01-02T03:04:05.000Z");
console.dir(instant);
print(instant);
###
console.debug("first %s last", "value");
console.log("first %s last", "value");
###
class Example {
    constructor(value) { this.value = value; }
    getValue() { return this.value; }
}
function example(value) { return value; }
print(String(Example));
print(String(example.bind(null, 42)));
###
print(JSON.stringify(print.name), typeof print.help);
###
const value = {};
value.self = value;
try {
    print(EJSON.stringify(value));
} catch (error) {
    print(error.name, error.message);
}
###
for (const key of [1, "key"]) {
    try {
        print(EJSON.stringify(new Map([[key, "a"]])));
    } catch (error) {
        print(error.name, error.message);
    }
}
###
(async () => {
    const events = [];
    queueMicrotask(() => events.push("initial microtask"));
    setTimeout(() => {
        events.push("first timer");
        queueMicrotask(() => events.push("timer microtask"));
    }, 5);
    sleep(35);
    print("after first sleep", events.join(","));
    setTimeout(() => events.push("second timer"), 5);
    sleep(35);
    print("after second sleep", events.join(","));
    setTimeout(() => events.push("awaited timer"), 5);
    queueMicrotask(() => events.push("final microtask"));
    await Promise.resolve();
    print("after microtask await", events.join(","));
    await new Promise(resolve => setTimeout(resolve, 25));
    print("after timer await", events.join(","));
})()
###
const instant = ISODate("2000-01-02T03:04:05.000Z");
print(instant.toISOString());
print("has zone name", /\([^)]+\)$/.test(instant.toString()));
###
try {
    JSON.stringify({value: 1n});
} catch (error) {
    print(error.name, error.message);
}
