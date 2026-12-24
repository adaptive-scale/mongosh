// parity: nodb
print(process.version, process.versions.node, process.platform, process.arch, process.release.name, process.argv.length, process.argv.slice(2, 4), typeof process.pid, typeof process.ppid, typeof process.uptime())
###
process.env.NEW = 5; print(process.env.NEW, typeof process.env.NEW, "NEW" in process.env, delete process.env.NEW, process.env.NEW, typeof process.env.PATH, process.env.nope, Object.keys(process.env).includes("PATH")); try { process.env.X = Symbol("a") } catch (e) { print(e.name, e.message) }
###
print(process.hrtime().length, typeof process.hrtime.bigint(), process.hrtime([0, 0]).length, Object.keys(process.memoryUsage()), typeof process.memoryUsage.rss(), typeof process.umask(), typeof process.getuid(), process.stdout.isTTY, process.stdout.fd, process.stderr.fd, typeof process.stdin)
###
process.stdout.write("no newline"); process.stdout.write(" then\n"); process.stderr.write("to stderr\n"); process.stdout.write(Buffer.from("bytes\n"), () => print("written"))
###
process.on("exit", c => process.stdout.write(`exit ${c} ${process.exitCode}\n`)); process.exitCode = 3; print("body")
###
process.on("exit", c => process.stdout.write(`exit ${c}\n`)); process.exit(4)
###
process.once("custom", (...a) => print(a)); print(process.emit("custom", 1, 2), process.emit("custom"), process.listenerCount("exit") >= 0, Object.prototype.toString.call(process))
###
try { process.chdir("/nowhere") } catch (e) { print(e.name, e.code, e.message.replace(process.cwd(), "."), e.syscall, e.path === process.cwd(), e.dest) } process.chdir("/"); print(process.cwd())
###
try { process.kill(process.pid, 0); print("alive"); process.kill(process.pid, "SIGNOPE") } catch (e) { print(e.name, e.code, e.message) } try { process.kill(99999999, 0) } catch (e) { print(e.name, e.code, e.message, e.syscall) }
###
process.emitWarning("careful", { code: "W1", type: "Custom" }); print("after")
###
print(process.getBuiltinModule("fs") === require("fs"), process.getBuiltinModule("nope"), process.features.inspector !== undefined, process.config !== undefined, process === require("process"))
###
const attempt = f => { try { print(f()) } catch (e) { print(e.name, e.code, String(e.message).split("\n")[0].replaceAll(process.cwd(), ".")) } }; for (const f of [() => process.chdir(5), () => process.umask("9"), () => { process.umask(0o27); return process.umask("022").toString(8) }, () => process.umask().toString(8), () => process.hrtime(5), () => process.hrtime([1]), () => process.kill("x"), () => process.exit("nope"), () => process.setUncaughtExceptionCaptureCallback(5), () => process.cpuUsage({}), () => process.getBuiltinModule(5), () => process.emitWarning(5)]) attempt(f)
###
process.on("warning", w => print("warning", w.name, w.message, w.code, w.detail)); process.emitWarning("m", { type: "T", code: "C", detail: "D" }); process.emitWarning("plain"); new Promise(done => setTimeout(done, 1000))
###
process.nextTick((...a) => print("tick", a), 1, 2); Promise.resolve().then(() => print("micro")); queueMicrotask(() => print("queued")); process.nextTick(() => { print("tick 2"); process.nextTick(() => print("nested")) }); print("sync"); new Promise(done => setTimeout(done, 1000))
###
print(Object.keys(process.cpuUsage()), Object.keys(process.resourceUsage()), Object.keys(process.versions).includes("node"), process.title.length > 0, process.exitCode, process.argv0.length > 0, Array.isArray(process.execArgv), process.execPath.startsWith("/"))
###
process.on("exit", () => { print("first"); process.exitCode = 7 }); process.on("exit", c => print("second", c, process.exitCode)); 0
###
process.on("exit", () => { throw new Error("in exit") }); 0
###
print("A" in process.env, process.env.A = undefined, "A" in process.env, process.env.A); Object.assign(process.env, { B: 1, C: null }); print(process.env.B, process.env.C, Object.getOwnPropertyDescriptor(process.env, "B")); process.env.TZ = "Asia/Tokyo"; print(child_process.execSync("echo $B$TZ").toString())
###
fs.writeFileSync(os.tmpdir() + "/msh.env", "A=1\nB=\"two words\"\n# no\nexport C='x' # tail\nD=\n"); process.loadEnvFile(os.tmpdir() + "/msh.env"); print(process.env.A, process.env.B, process.env.C, JSON.stringify(process.env.D)); print(util.parseEnv("X=`a\nb`\nY = 2 \nbad line\nZ=\"a\\nb\""))
###
process.on("warning", w => print("warning", w.name, w.message)); process.emitWarning(new RangeError("r")); new Promise(done => setTimeout(done, 1000))
