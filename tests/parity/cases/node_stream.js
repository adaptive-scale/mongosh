// parity: nodb cwd=node/files
const { pipeline } = require("stream/promises"); const d = fs.mkdtempSync(os.tmpdir() + "/msh-"); pipeline(fs.createReadStream("text.txt"), zlib.createGzip(), fs.createWriteStream(d + "/t.gz")).then(() => { print(zlib.gunzipSync(fs.readFileSync(d + "/t.gz")).toString()); fs.rmSync(d, { recursive: true }) })
###
(async () => { for await (const chunk of fs.createReadStream("text.txt", { encoding: "utf8", highWaterMark: 7 })) print(JSON.stringify(chunk)) })()
###
const { Readable, Transform } = stream; const up = new Transform({ transform(chunk, encoding, callback) { callback(null, chunk.toString().toUpperCase()) } }); Readable.from(["a", "b"]).pipe(up).on("data", d => print(d)).on("end", () => print("end"))
###
fs.createReadStream("/no/file").on("error", e => print(e.code, e.message)).on("close", () => print("closed")); 0
###
(async () => { const f = await fs.promises.open("text.txt"); for await (const line of f.readLines()) print(JSON.stringify(line)) })()
###
const w = fs.createWriteStream(os.tmpdir() + "/msh-write"); print(w.write("a"), w.path.endsWith("msh-write")); w.end("b", () => { print(fs.readFileSync(w.path, "utf8"), w.bytesWritten); fs.unlinkSync(w.path) }); 0
###
stream.Readable.from([1, 2, 3]).filter(x => x > 1).toArray().then(a => print(a))
###
process.stdout.write("no newline"); process.stdout.write("\n", () => print("written")); print(process.stdout.isTTY, process.stdout.fd, process.stdout.writable)
###
const { finished, PassThrough } = require("stream"); const p = new PassThrough(); finished(p, e => print("finished", e?.message)); p.destroy(new Error("stopped")); 0
