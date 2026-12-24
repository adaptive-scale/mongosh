// parity: nodb cwd=node/files
const cp = require("child_process"); print(cp.execSync("echo hi; echo err >&2", { stdio: "pipe" }), cp.execSync("cat", { input: "in", encoding: "utf8" }), cp.execFileSync("printf", ["%s|", "a b", "$HOME"]).toString(), cp.execSync("echo $X", { env: { X: "y" } }).toString(), cp.execSync("pwd", { cwd: "/" }).toString())
###
const r = child_process.spawnSync("sh", ["-c", "echo out; echo err >&2; exit 3"]); print(r.status, r.signal, r.stdout, r.stderr.toString(), r.output.length, r.error, typeof r.pid); const n = child_process.spawnSync("no-such-cmd"); print(n.status, n.error.code, n.error.message, n.error.syscall, n.error.path, n.error.spawnargs, n.stdout)
###
try { child_process.execSync("echo bad >&2; exit 2", { stdio: "pipe" }) } catch (e) { print(e.name, e.message, e.status, e.signal, e.stderr.toString(), e.output.length) } try { child_process.execFileSync("no-such-cmd") } catch (e) { print(e.code, e.message) } const t = child_process.spawnSync("sleep", ["5"], { timeout: 50 }); print(t.status, t.signal, t.error.code, t.error.message)
###
child_process.exec("echo out; echo err >&2", (e, o, s) => print("exec", e, JSON.stringify(o), JSON.stringify(s))); new Promise(done => setTimeout(done, 1000))
###
child_process.exec("exit 5", (e) => print(e.name, e.code, e.killed, e.signal, e.cmd, e.message)); new Promise(done => setTimeout(done, 1000))
###
child_process.execFile("no-such-cmd", (e, o) => print(e.code, e.message, JSON.stringify(o))); new Promise(done => setTimeout(done, 1000))
###
const c = child_process.spawn("sh", ["-c", "cat; echo done; exit 4"]); c.stdout.setEncoding("utf8"); let o = ""; c.stdout.on("data", d => o += d); c.on("exit", (code, sig) => print("exit", code, sig)); c.on("close", code => print("close", code, o)); c.on("spawn", () => print("spawned", typeof c.pid)); c.stdin.write("typed "); c.stdin.end("end\n"); new Promise(done => setTimeout(done, 1000))
###
child_process.spawn("no-such-cmd", ["x"]).on("error", e => print(e.code, e.message, e.errno, e.syscall, e.path, e.spawnargs)); new Promise(done => setTimeout(done, 1000))
###
const k = child_process.spawn("sleep", ["9"]); k.on("exit", (c, s) => print(c, s, k.killed, k.signalCode)); print(k.kill()); new Promise(done => setTimeout(done, 1000))
###
util.promisify(child_process.exec)("echo p").then(r => print(r)).then(() => util.promisify(child_process.execFile)("sh", ["-c", "exit 1"])).catch(e => print(e.code, e.stdout === ""))
###
for (const f of [() => child_process.spawnSync(), () => child_process.execSync(5), () => child_process.spawn(""), () => child_process.spawnSync("x", 5), () => child_process.exec("ls", { timeout: -1 }), () => child_process.spawnSync("ls", { cwd: 5 })]) try { print(f()) } catch (e) { print(e.name, e.code, e.message) }
###
child_process.execSync("echo inherited", { stdio: "inherit" }); child_process.spawnSync("echo", ["$HOME", "shell"], { stdio: "inherit", shell: false }); print(child_process.spawnSync("echo a | tr a b", { shell: true }).stdout.toString())
###
child_process.execSync("exit 9")
###
const r = child_process.spawnSync("sh", ["-c", "sleep 9"], { timeout: 50 }); print(r.status, r.signal, r.error.code, r.error.message); try { child_process.execSync("yes", { maxBuffer: 10, stdio: "pipe" }) } catch (e) { print(e.code, e.message, e.stdout.length) }
###
const seen = []; child_process.exec("exec sleep 9", { timeout: 50 }, e => { seen.push(["timeout", e.killed, e.signal, e.code]); child_process.exec("yes | head -c 50", { maxBuffer: 10 }, (e, o) => { seen.push(["buffer", e.code, e.message, o.length]); process.stdout.write(util.inspect(seen)) }) }); new Promise(done => setTimeout(done, 1000))
###
const ac = new AbortController(); child_process.execFile("sleep", ["9"], { signal: ac.signal }, e => print(e.name, e.code, e.message)); ac.abort(); new Promise(done => setTimeout(done, 1000))
###
const c = child_process.spawn("cat"); c.stdout.on("data", d => print("data", String(d))); c.on("close", (a, b) => print("close", a, b)); c.stdin.write("one"); c.stdin.end(); print(typeof c.pid, c.connected, c.spawnargs, c.spawnfile, c.exitCode); new Promise(done => setTimeout(done, 1000))
###
const c = child_process.spawn("sh", ["-c", "trap \"exit 5\" TERM; echo ready; while :; do sleep 0.01; done"]); c.stdout.once("data", () => c.kill()); c.on("exit", (a, b) => process.stdout.write(`exit ${a} ${b}\n`)); new Promise(done => setTimeout(done, 1000))
###
const c = child_process.spawn("sh", ["-c", "echo $0 $1; pwd; echo $V"], { argv0: "custom", cwd: "/", env: { V: "set", PATH: process.env.PATH } }); c.stdout.on("data", d => print(String(d))); c.on("close", () => child_process.spawn("true", { stdio: "ignore" }).on("exit", c => print("ignored", c))); new Promise(done => setTimeout(done, 1000))
###
const c = child_process.spawn("sleep", ["9"], { detached: true, stdio: "ignore" }); c.unref(); process.kill(c.pid); print("done")
