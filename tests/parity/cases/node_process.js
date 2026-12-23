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
