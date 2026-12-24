// parity: nodb cwd=node/files
const { pipeline } = require("stream/promises"); const d = fs.mkdtempSync(os.tmpdir() + "/msh-"); pipeline(fs.createReadStream("text.txt"), zlib.createGzip(), fs.createWriteStream(d + "/t.gz")).then(() => { print(zlib.gunzipSync(fs.readFileSync(d + "/t.gz")).toString()); fs.rmSync(d, { recursive: true }) })
###
(async () => { for await (const chunk of fs.createReadStream("text.txt", { encoding: "utf8", highWaterMark: 7 })) print(JSON.stringify(chunk)) })()
###
const { Readable, Transform } = stream; const up = new Transform({ transform(chunk, encoding, callback) { callback(null, chunk.toString().toUpperCase()) } }); Readable.from(["a", "b"]).pipe(up).on("data", d => print(d)).on("end", () => print("end")); new Promise(done => setTimeout(done, 1000))
###
fs.createReadStream("/no/file").on("error", e => print(e.code, e.message)).on("close", () => print("closed")); new Promise(done => setTimeout(done, 1000))
###
(async () => { const f = await fs.promises.open("text.txt"); for await (const line of f.readLines()) print(JSON.stringify(line)) })()
###
const w = fs.createWriteStream(os.tmpdir() + "/msh-write"); print(w.write("a"), w.path.endsWith("msh-write")); w.end("b", () => { print(fs.readFileSync(w.path, "utf8"), w.bytesWritten); fs.unlinkSync(w.path) }); new Promise(done => setTimeout(done, 1000))
###
stream.Readable.from([1, 2, 3]).filter(x => x > 1).toArray().then(a => print(a))
###
process.stdout.write("no newline"); process.stdout.write("\n", () => print("written")); print(process.stdout.isTTY, process.stdout.fd, process.stdout.writable)
###
const { finished, PassThrough } = require("stream"); const p = new PassThrough(); finished(p, e => print("finished", e?.message)); p.destroy(new Error("stopped")); new Promise(done => setTimeout(done, 1000))
###
const { Duplex, Writable, compose } = stream; const w = new Writable({ highWaterMark: 3, write(c, e, cb) { setImmediate(() => { print("write", c.toString()); cb() }) } }); print(w.write("ab"), w.write("cd"), w.writableNeedDrain, w.writableLength); w.on("drain", () => { print("drain"); w.end() }); w.on("finish", () => print("finish")); w.on("close", () => print("close")); new Promise(done => setTimeout(done, 1000))
###
const { Readable } = stream; const r = new Readable({ read() { } }); r.push("abc"); r.push("def"); r.push(null); r.on("readable", () => { let c; while ((c = r.read(2)) !== null) print(String(c)) }); r.on("end", () => print("end", r.readableEnded, r.destroyed)); new Promise(done => setTimeout(done, 1000))
###
const { Readable } = stream; (async () => { print(await Readable.from([1, 2, 3, 4]).map(async x => x * 2).take(3).reduce((a, b) => a + b, 0), await Readable.from(["a", "b"]).toArray(), await Readable.from([1, 2]).some(x => x > 1)); try { for await (const x of new Readable({ read() { this.destroy(new Error("broken")) } })) print(x) } catch (e) { print(e.message) } })()
###
const { pipeline, Transform, PassThrough } = stream; pipeline(stream.Readable.from(["x"]), new Transform({ transform(c, e, cb) { cb(new Error("bad transform")) } }), new PassThrough(), e => print("pipeline", e.message)); const w = new stream.Writable({ write(c, e, cb) { cb() } }); w.on("error", e => print(e.code, e.message)); w.end("a"); w.write("b"); new Promise(done => setTimeout(done, 1000))
###
const ac = new AbortController(), r = stream.addAbortSignal(ac.signal, new stream.Readable({ read() { } })); r.on("error", e => print(e.name, e.code)); ac.abort(); new Promise(done => setTimeout(done, 1000))
###
fs.createReadStream("text.txt", { start: 2, end: 5 }).on("open", fd => print("open", typeof fd)).on("data", d => print(String(d))).on("close", () => print("close")); new Promise(done => setTimeout(done, 1000))
