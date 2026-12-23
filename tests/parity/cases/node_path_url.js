// parity: nodb
print(path.join("/a", "..", "b", "./c/"), path.resolve("/x", "y", "../z"), path.normalize("a//b/../c/."), path.basename("/a/b.txt", ".txt"), path.extname(".bashrc"), path.extname("a.b.c"), path.dirname("/a/b/c"), path.isAbsolute("a"), path.relative("/a/b/c", "/a/d"), path.sep, path.delimiter)
###
print(path.parse("/home/u/file.tar.gz"), path.format({ dir: "/d", name: "n", ext: "e" }), path.toNamespacedPath("/a"), path.matchesGlob("a/b.js", "a/*.js"))
###
print(path.win32.join("C:\\a", "..", "b"), path.win32.parse("C:\\x\\y.z"), path.win32.relative("C:\\a\\b", "C:\\a\\c"), path.win32.normalize("C:/a/./b"), path.win32.isAbsolute("C:/"), path.posix === path, path.win32.win32 === path.win32)
###
for (const f of [() => path.join(1), () => path.resolve({}), () => path.basename(), () => path.format("x"), () => path.dirname(null)]) { try { f() } catch (e) { print(e.name, e.code, e.message) } }
###
const u = new URL("https://user:pa%20ss@example.com:8080/p/a/t/h?query=string&a=1#hash"); print(u); print(u.href, u.origin, u.port, u.searchParams.get("a"), JSON.stringify(u), String(u))
###
const u = new URL("../x?y=1", "http://h.test/a/b/c"); u.searchParams.append("z", "é &"); u.hash = "q"; u.port = "80"; u.protocol = "https"; print(u.href, u.port === "", URL.canParse("x"), URL.canParse("x", "http://a"), URL.parse("nope"))
###
for (const f of [() => new URL("nope"), () => new URL(), () => new URL("/a", "b"), () => url.fileURLToPath("http://x"), () => url.fileURLToPath(5), () => new URLSearchParams([1])]) { try { print(f()) } catch (e) { print(e.name, e.code, e.message, e.input, e.base) } }
###
const p = new URLSearchParams("a=1&b=2&a=3"); p.append("c", "x y"); p.delete("b"); print(p, p.toString(), p.getAll("a"), p.has("a", "3"), p.size, [...p], [...p.keys()]); p.sort(); p.set("a", 9); print(String(p), new URLSearchParams({ q: "ü" }) + "", new URLSearchParams([["k", "v"]]).get("k"), p.get("none"))
###
print(url.fileURLToPath("file:///a%20b/c"), url.pathToFileURL("/a b/#c?").href, url.domainToASCII("español.com"), url.domainToUnicode("xn--espaol-zwa.com"), url.urlToHttpOptions(new URL("http://a:b@c.d:1/e?f")).auth)
###
print(url.parse("http://user:pass@host.com:80/p/a?query=string#hash")); print(url.parse("/a?b=c&d", true).query.b, url.resolve("/one/two", "three"), url.format({ protocol: "http", host: "x.y", pathname: "/z", query: { a: 1 } }), url.format(new URL("http://測試.com/#h"), { fragment: false, unicode: true }))
###
print(querystring.parse("a=1&b=2&a=3&c=%20x+y"), querystring.stringify({ a: [1, 2], b: "x y", c: true, d: null }), querystring.escape("a&b"), querystring.unescape("%41%zz"), querystring.parse("a:1;b:2", ";", ":"))
