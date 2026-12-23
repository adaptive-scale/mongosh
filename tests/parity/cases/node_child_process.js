// parity: nodb cwd=node/files
const cp = require("child_process"); print(cp.execSync("echo hi; echo err >&2", { stdio: "pipe" }), cp.execSync("cat", { input: "in", encoding: "utf8" }), cp.execFileSync("printf", ["%s|", "a b", "$HOME"]).toString(), cp.execSync("echo $X", { env: { X: "y" } }).toString(), cp.execSync("pwd", { cwd: "/" }).toString())
###
const r = child_process.spawnSync("sh", ["-c", "echo out; echo err >&2; exit 3"]); print(r.status, r.signal, r.stdout, r.stderr.toString(), r.output.length, r.error, typeof r.pid); const n = child_process.spawnSync("no-such-cmd"); print(n.status, n.error.code, n.error.message, n.error.syscall, n.error.path, n.error.spawnargs, n.stdout)
###
try { child_process.execSync("echo bad >&2; exit 2", { stdio: "pipe" }) } catch (e) { print(e.name, e.message, e.status, e.signal, e.stderr.toString(), e.output.length) } try { child_process.execFileSync("no-such-cmd") } catch (e) { print(e.code, e.message) } const t = child_process.spawnSync("sleep", ["5"], { timeout: 50 }); print(t.status, t.signal, t.error.code, t.error.message)
###
child_process.exec("echo out; echo err >&2", (e, o, s) => print("exec", e, JSON.stringify(o), JSON.stringify(s))); 0
###
child_process.exec("exit 5", (e) => print(e.name, e.code, e.killed, e.signal, e.cmd, e.message)); 0
###
child_process.execFile("no-such-cmd", (e, o) => print(e.code, e.message, JSON.stringify(o))); 0
###
const c = child_process.spawn("sh", ["-c", "cat; echo done; exit 4"]); c.stdout.setEncoding("utf8"); let o = ""; c.stdout.on("data", d => o += d); c.on("exit", (code, sig) => print("exit", code, sig)); c.on("close", code => print("close", code, o)); c.on("spawn", () => print("spawned", typeof c.pid)); c.stdin.write("typed "); c.stdin.end("end\n"); 0
###
child_process.spawn("no-such-cmd", ["x"]).on("error", e => print(e.code, e.message, e.errno, e.syscall, e.path, e.spawnargs)); 0
###
const k = child_process.spawn("sleep", ["9"]); k.on("exit", (c, s) => print(c, s, k.killed, k.signalCode)); print(k.kill())
###
util.promisify(child_process.exec)("echo p").then(r => print(r)).then(() => util.promisify(child_process.execFile)("sh", ["-c", "exit 1"])).catch(e => print(e.code, e.stdout === ""))
###
for (const f of [() => child_process.spawnSync(), () => child_process.execSync(5), () => child_process.spawn(""), () => child_process.spawnSync("x", 5), () => child_process.exec("ls", { timeout: -1 }), () => child_process.spawnSync("ls", { cwd: 5 })]) try { print(f()) } catch (e) { print(e.name, e.code, e.message) }
###
child_process.execSync("echo inherited", { stdio: "inherit" }); child_process.spawnSync("echo", ["$HOME", "shell"], { stdio: "inherit", shell: false }); print(child_process.spawnSync("echo a | tr a b", { shell: true }).stdout.toString())
###
child_process.execSync("exit 9")
