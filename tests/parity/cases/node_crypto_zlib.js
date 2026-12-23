// parity: nodb
for (const a of ["md5", "sha1", "sha256", "sha384", "sha512", "SHA256", "RSA-SHA256", "sha224", "sha512-256", "ripemd160", "sha3-256"]) print(a, crypto.createHash(a).update("abc").digest("hex"))
###
const h = crypto.createHash("sha256"); h.update("a").update(Buffer.from("b")); const c = h.copy(); print(h.digest("base64"), c.update("c").digest(), crypto.createHash("md5").update("ff", "hex").digest("base64url")); for (const f of [() => h.update("x"), () => h.digest(), () => crypto.createHash("nope"), () => crypto.createHash(), () => crypto.createHash("md5").update(5), () => crypto.createHmac("nope", "k"), () => crypto.createHmac("md5"), () => crypto.randomBytes(-1), () => crypto.randomBytes("x"), () => crypto.randomInt(5, 1), () => crypto.timingSafeEqual(Buffer.alloc(1), Buffer.alloc(2)), () => crypto.createHash("md5").digest("bad")]) try { print(f()) } catch (e) { print(e.name, e.code, e.message) }
###
print(crypto.createHmac("sha256", "key").update("data").digest("hex"), crypto.createHmac("md5", Buffer.from("k")).update("d").digest("base64"), crypto.createHmac("sha512", "k".repeat(200)).update("").digest("hex").slice(0, 16), crypto.hash("sha1", "abc"), crypto.hash("sha1", "abc", "base64"))
###
print(crypto.randomBytes(8).length, Buffer.isBuffer(crypto.randomBytes(1)), /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(crypto.randomUUID()), crypto.randomInt(1), crypto.randomInt(3, 4), crypto.getRandomValues(new Uint8Array(3)).length, crypto.randomFillSync(Buffer.alloc(4)).length, crypto.timingSafeEqual(Buffer.from("a"), Buffer.from("a")), crypto.getHashes().includes("sha256"))
###
print(crypto.pbkdf2Sync("p", "s", 10, 16, "sha256").toString("hex"), crypto.scryptSync("p", "s", 16, { N: 16 }).toString("hex"), Buffer.from(crypto.hkdfSync("sha256", "k", "s", "i", 16)).toString("hex")); crypto.pbkdf2("p", "s", 1, 8, "sha1", (e, k) => print("cb", e, k)); 0
###
crypto.randomBytes(4, (e, b) => print("rb", e, b.length)); crypto.randomInt(1, (e, n) => print("ri", e, n))
###
const k = Buffer.alloc(32, 1), iv = Buffer.alloc(16, 2); const c = crypto.createCipheriv("aes-256-cbc", k, iv); const x = c.update("secret", "utf8", "hex") + c.final("hex"); const d = crypto.createDecipheriv("aes-256-cbc", k, iv); print(x, d.update(x, "hex", "utf8") + d.final("utf8"))
###
const t = "hello hello hello hello"; for (const [c, d] of [["gzipSync", "gunzipSync"], ["deflateSync", "inflateSync"], ["deflateRawSync", "inflateRawSync"], ["brotliCompressSync", "brotliDecompressSync"], ["zstdCompressSync", "zstdDecompressSync"], ["gzipSync", "unzipSync"]]) { const z = zlib[c](t); print(c, Buffer.isBuffer(z), z.length < 40, zlib[d](z).toString()) } print(zlib.inflateSync(zlib.deflateSync(t, { level: 9 })).length, zlib.constants.Z_BEST_COMPRESSION, zlib.crc32("hello"))
###
for (const f of [() => zlib.gunzipSync("nope"), () => zlib.inflateSync(Buffer.from([1, 2])), () => zlib.gunzipSync(zlib.gzipSync("abc").subarray(0, 8)), () => zlib.gzipSync(5), () => zlib.brotliDecompressSync(Buffer.from("x")), () => zlib.gunzipSync(zlib.gzipSync("a".repeat(100)), { maxOutputLength: 5 })]) try { print(f()) } catch (e) { print(e.name, e.code, e.errno, e.message) }
###
zlib.gzip("hi", (e, b) => zlib.gunzip(b, (e2, t) => print(e, e2, t.toString()))); 0
###
zlib.gunzip("bad", (e, b) => print(e.code, b)); util.promisify(zlib.deflate)("x").then(b => print(zlib.inflateSync(b)))
