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
