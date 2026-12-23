// parity: nodb cwd=node/files
setImmediate(() => print("immediate")); process.nextTick(() => print("tick")); Promise.resolve().then(() => print("micro")); fs.readFile("text.txt", () => { print("file"); setImmediate(() => print("inner immediate")); process.nextTick(() => print("inner tick")) }); print("sync")
###
const t = require("timers/promises"); t.setTimeout(5, "v").then(v => print(v)); t.setImmediate("i").then(v => print(v)); 0
###
const t = require("timers/promises"); (async () => { let n = 0; for await (const x of t.setInterval(1, "k")) { print(x); if (++n == 2) break } })()
###
const ac = new AbortController(); require("timers/promises").setTimeout(5000, null, { signal: ac.signal }).catch(e => print(e.name, e.code, e.message)); ac.abort()
###
print(timers.setTimeout === setTimeout, typeof timers.promises.setTimeout, util.promisify(setTimeout) === timers.promises.setTimeout); util.promisify(setTimeout)(1, "x").then(print)
###
// parity: async error diagnostic
fs.readFile("text.txt", () => { throw new RangeError("in callback") }); 0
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
