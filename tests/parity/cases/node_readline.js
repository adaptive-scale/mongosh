// parity: nodb cwd=node/files
require("./readline.js")(print)
###
print(Object.keys(require("readline")), Object.keys(require("readline/promises")), require("readline").promises === require("readline/promises"))
###
const tty = require("tty"); print(tty.isatty(99), Object.getOwnPropertyNames(tty.WriteStream.prototype), Object.getOwnPropertyNames(tty.ReadStream.prototype), tty.WriteStream.prototype instanceof stream.Duplex)
###
const tty = require("tty"); for (const f of [() => new tty.ReadStream(-1), () => new tty.WriteStream("a"), () => new tty.ReadStream(fs.openSync("text.txt"))]) try { f() } catch (e) { print(e.name, e.code, e.message, String(e.syscall)) }
