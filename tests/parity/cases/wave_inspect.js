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
let fired = false;
setTimeout(() => { fired = true; }, 5);
for (let i = 0; i < 2; i++) {
    sleep(30);
    print("timer fired", fired);
}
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
