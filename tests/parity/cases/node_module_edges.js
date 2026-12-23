// parity: nodb cwd=node/edges
const attempt = f => { try { print(f()) } catch (e) { print(e.name, e.code, String(e.message).split("\n")[0].replaceAll(process.cwd(), ".")) } }; for (const n of ["bad-config", "bad-target", "bad-target/ok", "bad-target/none", "imports", "both", "./empty.json", "./throws-null"]) attempt(() => require(n))
###
print(require("./reassigned"), require("./self"), require("./strict"), require("./leak"), require("./empty"), require("./list"), require("./shadow"))
###
const m = require("./live.mjs"); print(m.default, m.renamed, m.count, typeof m.increment, Object.keys(m))
###
const attempt = f => { try { print(f()) } catch (e) { print(e.name, e.code, String(e.message).split("\n")[0].replaceAll(process.cwd(), ".")) } }; attempt(() => require("./no-export.mjs")); attempt(() => require("./tla.mjs"))
###
require("./thrower")()
###
require("./throws-null")
###
const M = require("module"); const own = M._extensions[".txt"] = (m, f) => { m.exports = fs.readFileSync(f, "utf8").length }; fs.writeFileSync(os.tmpdir() + "/msh-ext.txt", "four"); print(require(os.tmpdir() + "/msh-ext.txt"), Object.keys(M._extensions))
###
const M = require("module"); const load = M._load; M._load = function (request, ...rest) { return request === "virtual" ? "mocked" : load.call(this, request, ...rest) }; print(require("virtual"), typeof require("fs").readFileSync)
###
const M = require("module"); const resolve = M._resolveFilename; M._resolveFilename = function (request, ...rest) { return resolve.call(this, request === "alias" ? "both" : request, ...rest) }; print(require("alias"))
###
print(require.resolve("both", { paths: [process.cwd()] }).split("/").slice(-3)); try { require.resolve("both", { paths: ["/"] }) } catch (e) { print(e.code) }
###
process.chdir("/"); print(require("both"), fs.existsSync("live.mjs"))
###
const a = require("./empty"); print(a === require("./empty.js"), a === require(process.cwd() + "/empty"), a === require("./node_modules/../empty"))
###
const { isBuiltin, createRequire, _nodeModulePaths, _resolveLookupPaths } = require("module"); print(["fs", "node:fs", "node:test", "test", "sqlite", "fs/promises", "node:x"].map(isBuiltin), _nodeModulePaths("/a/node_modules/b")); for (const f of ["relative", 5, "http://x"]) try { createRequire(f) } catch (e) { print(e.name, e.code, e.message) }
