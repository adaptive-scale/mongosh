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
###
for (const u of ["http://a.b:80/x/../y?q#h", "HTTP://EX.com/%7Efoo/ b", "file:///C:/a", "http://[::1]:3000/", "http://1.2.3/", "http://user@h/", "data:text/plain,hi", "mailto:a@b.c", "http://ü.com/ä?ö#ß", "http://h/?a=b&a=c d", "//x/y", "http://", "http://a b/", "http://h:99999/", "blob:http://h/1"]) try { const x = new URL(u); print(x.href, x.origin, x.host, x.port, x.pathname, x.search, x.hash, x.username) } catch (e) { print(e.code, e.input) }
###
const u = new URL("http://h/p?x=1#f"); for (const [k, v] of [["protocol", "ftp"], ["host", "n:81"], ["hostname", "bad host"], ["port", "x"], ["port", "443"], ["pathname", "a b"], ["search", ""], ["hash", "z"], ["username", "u:"], ["password", "@"], ["href", "https://new/"]]) { try { u[k] = v } catch (e) { print(e.code) } print(k, u.href) }
###
const u = new URL("https://a:b@測試.com:8/p?q#h"); print(url.format(u, { auth: false, fragment: false, search: false, unicode: true }), url.format(u), util.inspect(u.searchParams), util.inspect(u, { depth: -1 }), url.fileURLToPath("file:///C:/a%20b", { windows: true }), url.pathToFileURL("C:\\a b\\c", { windows: true }).href, url.pathToFileURL("\\\\srv\\x", { windows: true }).href)
###
for (const s of ["http://a.com:8080/b;c?d=e%20f", "//host/p", "javascript:alert(1)", "http://a@b@c/", "x:y", "http://a.com\\b", "mailto:u@h", "/p?a=1&a=2#z", "http://xn--/"]) try { const p = url.parse(s, true); print(p.href, p.protocol, p.host, p.port, p.pathname, JSON.stringify(p.query), p.hash, p.auth) } catch (e) { print(e.code, e.message) } print(url.resolve("http://a/b/c/d", "../e"), url.resolve("http://a/b", "?x"), url.resolve("/a/b/", "../../../c"))
###
const p = new URLSearchParams([["a", "1"], ["b", "é ~*()'!"]]); print(String(p), new URLSearchParams({ x: 1, y: [2, 3] }).toString(), new URLSearchParams("?a=%zz&b=+&=c&d").toString(), [...new URLSearchParams("a=1&a=2").entries()]); p.forEach((v, k, o) => print(k, v, o === p)); for (const f of [() => p.append("a"), () => new URLSearchParams([[1]]), () => p.get()]) try { f() } catch (e) { print(e.name, e.code, e.message) }
###
print(path.relative("/a/b/c", "/a/d"), path.relative("/a", "/a"), path.join(""), path.resolve("") === process.cwd(), path.normalize("/../a/"), path.extname("a."), path.extname(".a.b"), path.basename("a/b//"), path.basename("abc", "bc"), path.dirname("//a"), path.dirname("a"), path.parse("./.x"), path.win32.resolve("C:/a", "..\\b"), path.win32.join("//srv/share", "x"), path.win32.dirname("C:\\"), path.win32.parse("//s/h/f.t"), path.win32.relative("C:/a", "D:/b"), path.win32.toNamespacedPath("C:\\a"))
