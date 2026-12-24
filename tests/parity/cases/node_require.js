// parity: nodb cwd=node/base
try { require("a") } catch (e) { print(e.message.split("\n").slice(0, 2).join("|").replace(process.cwd(), "."), e.code, e.requireStack.length) }
###
require("./a")
###
require("b")
###
require("b-esm").value
###
require("c")
###
print(require("./data"), require("./dir"), require("./dir/"), require("./shebang"), require("./nested"))
###
print(require("cond"), require("cond/package.json").version, require("scoped-main"), require("@s/pkg"))
###
for (const name of ["cond/hidden.js", "cond/nope", "./missing", "/nowhere/x", "@s/none", "b/none"]) {
  try { print(require(name)) } catch (e) { print(name, e.name, e.code, e.message.split("\n")[0].replaceAll(process.cwd(), ".")) }
}
###
const a = require("./cycle/a"), b = require("./cycle/b"); print(a, b, a === require("./cycle/a.js"))
###
print(require("./scope"))
###
try { require("./throws") } catch (e) { print(e.name, e.message) }
print(Object.keys(require.cache).length);
try { require("./throws") } catch (e) { print(e.name, e.message) }
###
try { require("./bad.json") } catch (e) { print(e.name, e.message.startsWith(process.cwd() + "/bad.json: ")) }
try { require("./syntax") } catch (e) { print(e.name) }
###
try { require("tla") } catch (e) { print(e.name, e.code) }
###
const ns = require("./detect"); print(Object.keys(ns), ns.detected, ns.default.name, ns.__esModule, Object.prototype.toString.call(ns))
###
print(typeof require, typeof require.resolve, typeof require.resolve.paths, typeof require.cache, Object.keys(require.extensions), require.main)
###
print(require.resolve("fs"), require.resolve("node:fs"), require.resolve("./a").replace(process.cwd(), "."), require.resolve("b").replace(process.cwd(), "."))
print(require.resolve.paths("x")[0].replace(process.cwd(), "."), require.resolve.paths("fs"))
###
for (const bad of [undefined, 5, "", {}, null]) { try { require(bad) } catch (e) { print(e.name, e.code, e.message) } }
###
for (const name of ["node:nope", "nope:fs", "test", "node:FS"]) { try { print(require(name)) } catch (e) { print(e.name, e.code, e.message.split("\n")[0]) } }
###
print(require("fs") === fs, require("node:fs") === fs, require("fs/promises") === fs.promises, require("path").posix === require("path/posix"), require("util").types === require("util/types"))
###
load("./loaded.js")
###
delete require.cache[require.resolve("./a")]; require.cache[require.resolve("./dir")] = { exports: "patched" }; print(require("./a"), require("./dir"))
###
const { createRequire, builtinModules, isBuiltin } = require("module"); print(createRequire(process.cwd() + "/dir/x.js")("../a"), builtinModules.includes("fs"), isBuiltin("node:fs"), isBuiltin("nope"))
###
const m = new (require("module"))("virtual"); m._compile("module.exports = 40 + 2", "/virtual.js"); print(m.exports, m.id, m.loaded)
###
const g = require("./scope"); process.chdir("dir"); print(require("./a"))
