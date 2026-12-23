// parity: nodb cwd=node/missing
print(typeof require("http").request, typeof require("https").get, typeof require("http2").connect, http.STATUS_CODES[404], new http.Agent().maxSockets)
###
print(typeof require("net").connect, net.isIP("::1"), typeof require("tls").connect, typeof require("dgram").createSocket)
###
print(typeof require("dns").lookup, typeof require("dns/promises").resolve)
###
const { AsyncLocalStorage } = require("async_hooks"); const s = new AsyncLocalStorage(); s.run(1, () => setTimeout(() => print(s.getStore()))); new Promise(done => setTimeout(done, 1000))
###
const { performance, PerformanceObserver } = require("perf_hooks"); print(typeof performance.now(), typeof PerformanceObserver, typeof performance.timerify)
###
const rl = require("readline").createInterface({ input: require("stream").Readable.from(["a\nb\n"]) }); rl.on("line", l => print("line", l)); typeof require("readline/promises").createInterface; new Promise(done => setTimeout(done, 1000))
###
const vm = require("vm"); print(vm.runInNewContext("a + 1", { a: 1 }), new vm.Script("2 * 3").runInThisContext(), vm.isContext({}))
###
const v8 = require("v8"); print(v8.deserialize(v8.serialize({ a: new Date(5) })), Object.keys(v8.getHeapStatistics()).length > 5)
###
const { Worker, isMainThread, threadId } = require("worker_threads"); print(typeof Worker, isMainThread, threadId, typeof require("cluster").fork)
###
require("stream/consumers").text(stream.Readable.from(["a", "b"])).then(t => print(t))
###
const { ReadableStream } = require("stream/web"); (async () => { for await (const x of new ReadableStream({ start(c) { c.enqueue(1); c.close() } })) print(x) })()
###
print(typeof require("node:sqlite").DatabaseSync, typeof require("node:test"), require("node:sea").isSea())
###
print(typeof require("domain").create, typeof require("repl").start, typeof require("inspector").open, typeof require("wasi").WASI, typeof require("console").log)
###
for (const n of ["_http_agent", "_http_client", "_http_common", "_http_incoming", "_http_outgoing", "_http_server", "_stream_duplex", "_stream_passthrough", "_stream_readable", "_stream_transform", "_stream_wrap", "_stream_writable", "_tls_common", "_tls_wrap"]) print(n, typeof require(n))
###
print(["fetch", "Headers", "Request", "Response", "FormData", "WebSocket", "EventSource", "CloseEvent"].map(n => `${n} ${typeof globalThis[n]}`)); print(new Response("body").status, [...new Headers({ A: "1" })])
###
print(["Blob", "File"].map(n => `${n} ${typeof globalThis[n]}`)); new Blob(["ab", "c"]).text().then(t => print(t))
###
print(["ReadableStream", "WritableStream", "TransformStream", "TextDecoderStream", "TextEncoderStream", "CompressionStream", "DecompressionStream", "ByteLengthQueuingStrategy", "CountQueuingStrategy"].map(n => `${n} ${typeof globalThis[n]}`))
###
print(["MessageChannel", "MessagePort", "MessageEvent", "BroadcastChannel"].map(n => `${n} ${typeof globalThis[n]}`))
###
print(["Performance", "PerformanceEntry", "PerformanceMark", "PerformanceMeasure", "PerformanceObserver", "PerformanceResourceTiming"].map(n => `${n} ${typeof globalThis[n]}`))
###
print(["Crypto", "CryptoKey", "SubtleCrypto"].map(n => `${n} ${typeof globalThis[n]}`)); crypto.subtle.digest("SHA-256", Buffer.from("abc")).then(d => print(Buffer.from(d).toString("hex")))
###
print(typeof WebAssembly, WebAssembly.validate(new Uint8Array([0, 0x61, 0x73, 0x6d, 1, 0, 0, 0])))
###
print(typeof navigator, typeof Navigator, navigator.hardwareConcurrency > 0)
###
print(new URLPattern({ pathname: "/a/:id" }).exec("http://h/a/5").pathname.groups.id)
###
const k = Buffer.alloc(32, 1), iv = Buffer.alloc(12, 2), c = crypto.createCipheriv("aes-256-gcm", k, iv); c.setAAD(Buffer.from("aad")); print(c.update("secret", "utf8", "hex") + c.final("hex"), c.getAuthTag().toString("hex"))
###
print(crypto.getCiphers().includes("aes-256-gcm"), crypto.getCipherInfo("aes-128-cbc"))
###
const { publicKey, privateKey } = crypto.generateKeyPairSync("ed25519"); const s = crypto.sign(null, Buffer.from("m"), privateKey); print(s.length, crypto.verify(null, Buffer.from("m"), publicKey, s))
###
const { publicKey, privateKey } = crypto.generateKeyPairSync("rsa", { modulusLength: 1024 }); print(crypto.privateDecrypt(privateKey, crypto.publicEncrypt(publicKey, Buffer.from("m"))).toString(), crypto.createVerify("sha256").update("x").verify(publicKey, crypto.createSign("sha256").update("x").sign(privateKey)))
###
const a = crypto.createECDH("prime256v1"), b = crypto.createECDH("prime256v1"); a.generateKeys(); b.generateKeys(); print(a.computeSecret(b.getPublicKey()).equals(b.computeSecret(a.getPublicKey())), crypto.getCurves().includes("prime256v1"))
###
print(crypto.getDiffieHellman("modp14").getPrime().length, crypto.checkPrimeSync(7n), crypto.generatePrimeSync(32).byteLength)
###
print(typeof crypto.X509Certificate, new crypto.Certificate().verifySpkac(Buffer.from("x")))
###
print(crypto.argon2Sync("argon2id", { message: "p", nonce: Buffer.alloc(16), parallelism: 1, tagLength: 16, memory: 8, passes: 1 }).toString("hex"))
###
print(crypto.generateKeySync("hmac", { length: 64 }).symmetricKeySize, Object.keys(crypto.constants).length > 40)
###
try { child_process.fork("/no/such/file.js", { silent: true }).on("exit", c => print("exit", c)) } catch (e) { print(e.name, e.message) } new Promise(done => setTimeout(done, 1000))
###
const c = child_process.spawn("sh", ["-c", "echo three >&3"], { stdio: ["ignore", "ignore", "ignore", "pipe"] }); c.stdio[3].on("data", d => print(d.toString())); new Promise(done => setTimeout(done, 1000))
###
const w = fs.watch(os.tmpdir()); print(typeof w.close); w.close()
###
fs.watchFile("/no/such/file", () => {}); fs.unwatchFile("/no/such/file"); print("watched")
###
print(typeof tty.ReadStream.prototype.setRawMode); try { new tty.WriteStream(1e6) } catch (e) { print(e.name, e.code) }
###
print(["allowedNodeEnvironmentFlags", "debugPort", "dlopen", "execve", "finalization", "report", "setuid", "sourceMapsEnabled", "threadCpuUsage", "openStdin"].map(n => `${n} ${typeof process[n]}`))
###
const m = require("module"); print(["SourceMap", "constants", "enableCompileCache", "findPackageJSON", "register", "registerHooks", "runMain", "stripTypeScriptTypes", "wrap"].map(n => `${n} ${typeof m[n]}`))
###
try { process.dlopen({ exports: {} }, "/no/addon.node") } catch (e) { print(e.code) }
###
print(require("./visible"))
###
print(require("./order.mjs").order)
###
const { value } = require("./types.ts"); print(value)
