// parity: nodb cwd=node/files
setImmediate(() => print("immediate")); process.nextTick(() => print("tick")); Promise.resolve().then(() => print("micro")); fs.readFile("text.txt", () => { print("file"); setImmediate(() => print("inner immediate")); process.nextTick(() => print("inner tick")) }); print("sync"); new Promise(done => setTimeout(done, 1000))
###
const t = require("timers/promises"); t.setTimeout(100, "v").then(v => print(v)); t.setImmediate("i").then(v => print(v)); new Promise(done => setTimeout(done, 1000))
###
const t = require("timers/promises"); (async () => { let n = 0; for await (const x of t.setInterval(1, "k")) { print(x); if (++n == 2) break } })()
###
const ac = new AbortController(); require("timers/promises").setTimeout(5000, null, { signal: ac.signal }).catch(e => print(e.name, e.code, e.message)); ac.abort(); new Promise(done => setTimeout(done, 1000))
###
print(timers.setTimeout === setTimeout, typeof timers.promises.setTimeout, util.promisify(setTimeout) === timers.promises.setTimeout); util.promisify(setTimeout)(1, "x").then(print)
###
// parity: async error diagnostic
fs.readFile("text.txt", () => { throw new RangeError("in callback") }); new Promise(done => setTimeout(done, 1000))
###
fs.promises.readFile("text.txt", "utf8").then(t => { throw new Error("later " + t.length) })
###
fs.promises.readFile("text.txt", "utf8")
###
let order = []; fs.promises.stat(".").then(() => order.push("stat")); sleep(100); print(order)
###
const p = Promise.all(["text.txt", "bytes.bin", "text.txt"].map(f => fs.promises.readFile(f))); p.then(l => print(l.map(b => b.length)))
###
fs.readFile("text.txt", () => print("kept alive")); print("end of script")
###
print(typeof AbortSignal.timeout)
###
const t = setTimeout(() => print("never"), 5); t.unref(); print(t.hasRef(), t.ref().hasRef(), typeof t[Symbol.toPrimitive]()); clearTimeout(+t); const i = setInterval(() => { print("tick"); clearInterval(i) }, 1); setTimeout((...a) => print(a), 2, 1, 2); const im = setImmediate(() => print("no")); clearImmediate(im); new Promise(done => setTimeout(done, 1000))
###
const { scheduler } = require("timers/promises"); scheduler.wait(1).then(() => print("waited")); AbortSignal.any([AbortSignal.abort("why")]).addEventListener; print(AbortSignal.abort("r").reason, AbortSignal.abort().reason.name); try { AbortSignal.abort().throwIfAborted() } catch (e) { print(e.name, e.message) }
###
const s = AbortSignal.timeout(5); s.addEventListener("abort", () => print(s.reason.name, s.reason.code, s.aborted)); setTimeout(() => { }, 30); new Promise(done => setTimeout(done, 1000))
###
const ps = [fs.promises.readFile("/no/a"), fs.promises.stat("."), Promise.resolve(3)]; Promise.allSettled(ps).then(r => print(r.map(x => x.status), r[0].reason.code))
###
fs.promises.readFile("/no/x").finally(() => print("finally")).catch(e => { print(e.code); return fs.promises.access(".") }).then(v => print(v))
###
require("timers/promises").setTimeout("x").catch(e => print(e.code)); new Promise(done => setTimeout(done, 1000))
###
Promise.resolve().then(() => print("microtask")); print("first"); print("second")
###
setTimeout(() => print("late"), 500); print("end")
