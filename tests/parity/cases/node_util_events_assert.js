// parity: nodb
print(util.format("%s %d %i %f %j %o %O %% %c.", "a", "5", 5.5, "1.5", { a: 1 }, [1], { b: { c: {} } }, "css"), util.format("%s", 5n, "extra", { x: 1 }), util.format(1, 2, "3"), util.format("%s", { toString() { return "custom" } }), util.format("%x", 1))
###
print(util.inspect({ a: { b: { c: { d: 1 } } } }), util.inspect({ a: { b: { c: { d: 1 } } } }, { depth: 0 }), util.inspect({ a: { b: { c: { d: 1 } } } }, { depth: Infinity }), util.inspect("x"), util.inspect([1, , 3]), util.inspect({ a: 1, b: "x" }, { compact: false }), util.inspect(new Map([[1, { a: 2 }]]), { colors: true }))
###
class Foo { constructor() { this.x = 1 } [util.inspect.custom](depth, options, inspect) { return `Foo<${depth} ${inspect === util.inspect}>` } } print(util.inspect(new Foo()), util.inspect({ foo: new Foo() }), util.inspect.custom, util.inspect({ b: 1, a: 2 }, { sorted: true }), util.inspect("a".repeat(5), { maxStringLength: 2 }), util.inspect([1, 2, 3], { maxArrayLength: 1 }), util.inspect.defaultOptions.depth)
###
const f = util.promisify((a, cb) => cb(null, a + 1)); f(1).then(v => print(v, f.name, f.length)).then(() => util.promisify((cb) => cb(new RangeError("no")))()).catch(e => print(e.name, e.message))
###
util.callbackify(async x => x * 2)(4, (err, v) => print(err, v)); util.callbackify(() => Promise.reject(null))((err) => print(err.code, err.message, err.reason))
###
for (const f of [() => util.promisify(5), () => util.inherits(null, null), () => util.callbackify(1), () => util.styleText("nope", "x")]) { try { f() } catch (e) { print(e.name, e.code, e.message) } }
###
print(util.isDeepStrictEqual({ a: [1, { b: 2 }] }, { a: [1, { b: 2 }] }), util.isDeepStrictEqual([1], ["1"]), util.isDeepStrictEqual(new Set([{ a: 1 }]), new Set([{ a: 1 }])), util.isDeepStrictEqual(new Map([[1, 2]]), new Map([[1, 3]])), util.isDeepStrictEqual(NaN, NaN), util.isDeepStrictEqual(0, -0), util.isDeepStrictEqual(new Date(1), new Date(1)), util.isDeepStrictEqual(/a/g, /a/i))
###
print(["isDate", "isRegExp", "isPromise", "isMap", "isTypedArray", "isUint8Array", "isProxy", "isGeneratorFunction", "isAsyncFunction", "isNativeError", "isBoxedPrimitive", "isAnyArrayBuffer"].map(n => [n, [new Date, /a/, Promise.resolve(), new Map, new Uint8Array, new Proxy({}, {}), function* () { }, async () => { }, new Error, Object(1), new ArrayBuffer(1)].map(v => +util.types[n](v)).join("")].join(" ")).join("\n"))
###
print(util.stripVTControlCharacters("\u001b[31mx\u001b[0m"), JSON.stringify(util.styleText("red", "x", { validateStream: false })), util.toUSVString("a\ud800"), util.isArray([]), util.types.isDate(new Date), util.parseArgs({ args: ["-f", "--bar", "b", "pos"], options: { f: { type: "boolean", short: "f" }, bar: { type: "string" } }, allowPositionals: true }))
###
let w = util.deprecate(() => 5, "old thing", "DEP_X"); print(w(), w.length, util.inspect(new Proxy({ a: 1 }, {}), { showProxy: true }), util.getSystemErrorName(-2), util.types.isExternal({}))
###
const E = require("events"); const e = new E(); e.on("x", (...a) => print("on", a)); e.once("x", a => print("once", a)); e.prependListener("x", () => print("first")); print(e.emit("x", 1, 2), e.emit("x", 3), e.emit("y"), e.listenerCount("x"), e.eventNames()); print(E === E.EventEmitter, E.defaultMaxListeners, e.getMaxListeners(), e.off("x", () => { }) === e)
###
const e = new events(); for (const a of ["text", undefined, { a: 1 }]) { try { e.emit("error", a) } catch (x) { print(x.name, x.code, x.message, x.context) } } try { e.on("x", 5) } catch (x) { print(x.code, x.message) }
###
const e = new events(); e.on("newListener", n => print("new", n)); e.on("removeListener", n => print("removed", n)); const f = () => { }; e.on("a", f); e.once("b", f); e.removeListener("a", f); e.removeAllListeners("b"); print(e.rawListeners("newListener").length, e.listeners("a"))
###
const e = new events(); events.once(e, "go").then(v => print("got", v)); e.emit("go", 1, 2); events.once(e, "z").catch(x => print(x.message)); e.emit("error", new Error("bad")); class My extends events { constructor() { super(); this.v = 1 } } const m = new My(); m.on("q", function () { print(this.v, this === m) }); m.emit("q")
###
const e = new events({ captureRejections: true }); e.on("x", async () => { throw new Error("async") }); e.on("error", x => print("caught", x.message)); e.emit("x"); print(e)
###
for (const f of [() => assert(0), () => assert.ok(false, "msg"), () => assert.equal(1, 2), () => assert.strictEqual(1, 2), () => assert.strictEqual("a", "b", "own"), () => assert.notStrictEqual(1, 1), () => assert.fail(), () => assert.fail("f"), () => assert.ifError(new Error("i")), () => assert.throws(() => { }), () => assert.doesNotThrow(() => { throw new Error("d") }), () => assert.match("a", /b/), () => assert.notEqual(1, 1), () => assert.throws(() => { throw new Error("x") }, /y/)]) { try { f(); print("ok") } catch (e) { print(e.name, e.code, e.operator, e.generatedMessage, e.message) } }
###
for (const f of [() => assert.deepEqual({ a: 1 }, { a: "1" }), () => assert.deepStrictEqual({ a: 1, b: { c: [1, 2] } }, { a: 1, b: { c: [1, 3] } }), () => assert.deepStrictEqual([1, 2, 3], [1, 2, 3]), () => assert.notDeepStrictEqual({ a: 1 }, { a: 1 }), () => assert.deepStrictEqual(new Set([1]), new Set([2])), () => assert.partialDeepStrictEqual({ a: 1, b: 2 }, { a: 1 }), () => assert.strictEqual("a\nb\nc", "a\nx\nc")]) { try { f(); print("ok") } catch (e) { print(e.name, e.code, e.operator, e.message) } }
###
assert.throws(() => { throw new TypeError("bad") }, { name: "TypeError", message: "bad" }); assert.throws(() => { throw new TypeError("bad") }, TypeError); assert.rejects(Promise.reject(new Error("r")), /r/).then(() => print("rejects ok")); assert.rejects(Promise.resolve(1)).catch(e => print(e.message)); print(assert.strict.equal === assert.strictEqual, assert.AssertionError.name, new assert.AssertionError({ actual: 1, expected: 2, operator: "strictEqual" }).message)
###
assert.strictEqual(1, 2)
###
const { StringDecoder } = require("string_decoder"); const d = new StringDecoder("utf8"); print(d.write(Buffer.from([0xe2, 0x82])), d.write(Buffer.from([0xac])), d.end(Buffer.from([0xe2])), d.encoding, new StringDecoder("base64").write(Buffer.from("abcd")), new StringDecoder("hex").end(Buffer.from("a"))); try { new StringDecoder("zz") } catch (e) { print(e.name, e.code, e.message) }
###
print(os.EOL === "\n", os.platform(), os.type(), typeof os.cpus().length, os.tmpdir(), typeof os.uptime(), os.endianness(), Object.keys(os.userInfo()), os.constants.signals.SIGINT, os.devNull, Object.keys(os).sort().join())
