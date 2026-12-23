// parity: nodb
const v = { d: new Date(5), m: new Map([[1, { a: 1 }]]), s: new Set([1]), r: /a/gi, n: null, u: undefined, b: 5n, a: [1, , 3], t: new Uint8Array([1, 2]), o: Object(1) }; v.self = v; const c = structuredClone(v); print(c, c.self === c, c.m.get(1) !== v.m.get(1), structuredClone(new RangeError("x")).name)
###
for (const x of [Math.max, Symbol("s"), new WeakMap(), Promise.resolve()]) { try { structuredClone(x) } catch (e) { print(e.name, e.code, e.message, e instanceof DOMException) } } class A { constructor() { this.x = 1 } get y() { return 2 } } print(structuredClone(new A())); try { structuredClone() } catch (e) { print(e.name, e.code, e.message) }
###
const b = new ArrayBuffer(8); const c = structuredClone(b, { transfer: [b] }); print(b.byteLength, c.byteLength, structuredClone(Object.create({ p: 1 }, { q: { value: 1, enumerable: true } })), structuredClone(new Error("m", { cause: { a: 1 } })).cause)
###
print(new TextEncoder().encode("é"), new TextEncoder().encodeInto("héé", new Uint8Array(4)), new TextDecoder().decode(new Uint8Array([0xef, 0xbb, 0xbf, 65, 255])), new TextDecoder("latin1").encoding, new TextDecoder("utf-16le").decode(new Uint8Array([65, 0])), new TextDecoder("utf-8", { ignoreBOM: true }).decode(new Uint8Array([0xef, 0xbb, 0xbf])).length)
###
try { new TextDecoder("nope") } catch (e) { print(e.name, e.code, e.message) } try { new TextDecoder("utf-8", { fatal: true }).decode(new Uint8Array([255])) } catch (e) { print(e.name, e.code, e.message) } const d = new TextDecoder(); print(d.decode(new Uint8Array([0xe2, 0x82]), { stream: true }), d.decode(new Uint8Array([0xac])))
###
print(["assert", "buffer", "child_process", "crypto", "events", "fs", "os", "path", "querystring", "string_decoder", "timers", "url", "util", "zlib", "module", "constants", "punycode", "sys"].map(n => `${n} ${typeof globalThis[n]} ${Object.getOwnPropertyDescriptor(globalThis, n)?.enumerable}`).join("\n")); print(typeof global, global === globalThis, typeof Buffer, typeof URL, typeof performance.now(), typeof module, typeof exports)
###
path = 5; print(path, require("path").sep); var fs = "mine"; print(fs, typeof require("fs").readFileSync)
###
const os = require("os"); const util = require("util"); const { join } = path; print(typeof os.EOL, util.inspect(1), join("a", "b"))
###
print(new Event("x").type, new DOMException("m", "AbortError").code, new DOMException("m").name); const t = new EventTarget(); t.addEventListener("a", e => print(e.type, e.target === t), { once: true }); print(t.dispatchEvent(new Event("a")), t.dispatchEvent(new Event("a")))
###
const s = [Object(5n), Object("s"), new DataView(new ArrayBuffer(2)), [, 1], new Date(NaN), Object.create({ inherited: 1 }), new (class P { a = 1 })(), new BigInt64Array(1), new Map([[{}, new Set([1])]])]; print(s.map(v => { const c = structuredClone(v); return [c, c.constructor.name] })); const e = Object.assign(new TypeError("t"), { extra: 1, code: "C" }), f = structuredClone(new RangeError("r", { cause: 5 })); print(f.name, f.message, f.cause, typeof f.stack); print(structuredClone(e).extra, structuredClone(e).code)
###
for (const f of [() => structuredClone(), () => structuredClone(Math.max), () => structuredClone({ a: { b: Symbol("x") } }), () => structuredClone(1, 5), () => structuredClone({}, { transfer: [{}] }), () => structuredClone(new Proxy({}, {})), () => structuredClone(new WeakRef({})), () => { const b = new ArrayBuffer(1); structuredClone(b, { transfer: [b] }); structuredClone(b) }]) try { print(f()) } catch (e) { print(e.name, e.code, e.message) }
###
print(["utf8", "UTF-16", "iso-8859-2", "windows-1251", "shift_jis", "gbk", "euc-kr", "x-user-defined"].map(l => { try { return new TextDecoder(l).encoding } catch (e) { return e.code } })); print(new TextDecoder("windows-1251").decode(new Uint8Array([0xcf, 0xf0])), new TextDecoder("shift_jis").decode(new Uint8Array([0x82, 0xa0])), new TextDecoder("utf-8", { ignoreBOM: true }).decode(new Uint8Array([0xef, 0xbb, 0xbf, 65])).length, new TextDecoder().decode(new Uint8Array([0xf0, 0x9f, 65])))
###
const t = new EventTarget(); const h = { handleEvent(e) { print("object", e.type, e.cancelable, e.defaultPrevented) } }; t.addEventListener("x", h); t.addEventListener("x", e => { e.preventDefault(); e.stopImmediatePropagation() }); t.addEventListener("x", () => print("unreached")); print(t.dispatchEvent(new Event("x", { cancelable: true }))); const c = new CustomEvent("c", { detail: { a: 1 } }); print(c.detail, c instanceof Event, c.type); try { t.dispatchEvent(5) } catch (e) { print(e.name, e.code, e.message) }
###
print(structuredClone(new RangeError("r")) instanceof RangeError)
