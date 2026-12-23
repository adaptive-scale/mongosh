// parity: nodb
print(Buffer.from("héllo"), Buffer.from("68656c6c6f", "hex").toString(), Buffer.from("aGk", "base64").toString("latin1"), Buffer.from([1, 256, -1, 2.7]))
###
const b = Buffer.from("héllo wörld"); for (const e of ["utf8", "hex", "base64", "base64url", "latin1", "ascii", "utf16le", "binary", "ucs2"]) print(e, JSON.stringify(b.toString(e)), Buffer.from(b.toString(e), e).length)
###
print(Buffer.alloc(3), Buffer.alloc(5, "ab"), Buffer.alloc(2, 7), Buffer.alloc(4, "YQ==", "base64"), Buffer.allocUnsafe(2).length, Buffer.poolSize)
###
const a = Buffer.from("abc"), b = Buffer.from("abd"); print(a.equals(b), a.compare(b), Buffer.compare(b, a), a.equals(Buffer.from("abc")), a.compare(b, 0, 2, 0, 2))
###
const b = Buffer.from("this is a buffer is"); print(b.indexOf("is"), b.indexOf("is", 3), b.indexOf(Buffer.from("a b")), b.indexOf(97), b.lastIndexOf("is"), b.lastIndexOf("is", -3), b.includes("buf"), b.indexOf("zz"), b.indexOf("", 4), b.indexOf("is", -2))
###
const b = Buffer.from("0123456789"); print(b.slice(2, 4), b.subarray(-3), b.subarray(5, 2)); const s = b.slice(0, 2); s[0] = 65; print(b.toString(), b.toString("utf8", 1, 3), b.toString("hex", 8))
###
print(Buffer.concat([Buffer.from("a"), new Uint8Array([98]), Buffer.from("c")]), Buffer.concat([Buffer.from("abc")], 2), Buffer.concat([Buffer.from("a")], 3), Buffer.concat([]))
###
print(JSON.stringify(Buffer.from("hi")), Buffer.from(JSON.parse(JSON.stringify(Buffer.from("hi")))), Buffer.from({ length: 2, 0: 5, 1: 6 }), Buffer.from(new String("x")))
###
const b = Buffer.alloc(16); b.writeUInt32BE(0xdeadbeef, 0); b.writeInt16LE(-2, 4); b.writeDoubleBE(1.5, 6); print(b, b.readUInt32BE(), b.readInt16LE(4), b.readDoubleBE(6), b.readUIntBE(0, 3), b.readIntLE(0, 6)); b.writeBigInt64LE(-5n, 8); print(b.readBigInt64LE(8), b.readBigUInt64LE(8))
###
const b = Buffer.from([1, 2, 3, 4, 5, 6, 7, 8]); print(b.swap16(), b.swap32(), b.swap64()); try { Buffer.alloc(3).swap16() } catch (e) { print(e.name, e.code, e.message) }
###
const b = Buffer.alloc(6); print(b.write("héy"), b, b.write("zz", 5), b.write("6162", 1, "hex"), b, b.fill("xy", 1, 4), b.fill(0), b.copy(Buffer.alloc(2)))
###
for (const f of [() => Buffer.from(5), () => Buffer.from(null), () => Buffer.from(), () => Buffer.alloc("5"), () => Buffer.alloc(-1), () => Buffer.from("a", "nope"), () => Buffer.concat("x"), () => Buffer.alloc(2).readUInt32LE(), () => Buffer.alloc(4).readInt8(9), () => Buffer.alloc(4).writeUInt8(300), () => Buffer.from("a").equals("a"), () => Buffer.alloc(2).toString("bad"), () => Buffer.byteLength(5), () => Buffer.compare("a", 1), () => Buffer.alloc(4).readInt8(1.5), () => Buffer.alloc(1).fill("")]) { try { print(f()) } catch (e) { print(e.name, e.code, e.message) } }
###
print(Buffer.byteLength("héllo"), Buffer.byteLength("aGk=", "base64"), Buffer.byteLength(new ArrayBuffer(4)), Buffer.isBuffer(Buffer.alloc(1)), Buffer.isBuffer(new Uint8Array(1)), Buffer.isEncoding("UTF-8"), Buffer.isEncoding("x"), Buffer.isEncoding("utf-16le"))
###
print(Buffer.name, Buffer.length, Object.keys(Buffer), new Buffer(2).length, Buffer(3).length)
###
const { Buffer: B, constants, kMaxLength, atob: at, btoa: bt, isUtf8, isAscii, transcode, SlowBuffer } = require("buffer"); print(B === Buffer, at === atob, bt("hi"), at("aGk="), isUtf8(Buffer.from([0xff])), isAscii(Buffer.from("a")), typeof SlowBuffer)
###
try { atob("a") } catch (e) { print(e.name, e.message, e.code) } try { btoa("☃") } catch (e) { print(e.name, e.message, e.code) } print(atob(" aG k= "), btoa(null))
###
const b = new Binary(Buffer.from("hi")); print(b.buffer, Buffer.isBuffer(b.buffer), b.buffer.toString(), BinData(0, "aGk=").buffer instanceof Buffer, Binary.createFromBase64(Buffer.from("x").toString("base64")))
###
const b = Buffer.from([255, 254, 253]); let out = []; for (const [i, v] of b.entries()) out.push(i, v); print(out, [...b.keys()], b.at(-1), b.map(x => x - 1), b.filter(x => x > 253), b.toLocaleString("hex"), b.parent === b.buffer, b.readUint8(0), b.latin1Slice(0, 1))
###
print(Buffer.from("€").toString("latin1"), Buffer.from("€", "latin1"), Buffer.from([0xe2, 0x82]).toString(), Buffer.from("abc", "hex"), Buffer.from("zz", "hex"), Buffer.from("YWJj\nZGVm", "base64").toString(), Buffer.from("-_-_", "base64"))
###
const b = Buffer.alloc(24); for (const [n, v, o] of [["writeInt8", -5, 0], ["writeUInt16LE", 65535, 1], ["writeInt32BE", -2, 3], ["writeFloatLE", 1.5, 7], ["writeBigInt64BE", -3n, 11], ["writeUIntLE", 0x123456, 19, 3]]) print(n, b[n](v, o, ...(n === "writeUIntLE" ? [3] : []))); print(b, b.readInt8(0), b.readUInt16LE(1), b.readInt32BE(3), b.readFloatLE(7), b.readBigInt64BE(11), b.readUIntLE(19, 3))
###
for (const f of [() => Buffer.alloc(2).writeUInt8(256), () => Buffer.alloc(2).writeInt16BE(1, 1), () => Buffer.alloc(2).readUInt8(2), () => Buffer.alloc(2).readUInt8(0.5), () => Buffer.alloc(2).readUIntBE(0, 7), () => Buffer.alloc(2).fill("zz", "hex"), () => Buffer.alloc(2).copy(5), () => Buffer.alloc(2).write(5), () => Buffer.alloc(2).toString("nope"), () => Buffer.alloc(2).equals(5), () => Buffer.alloc(2).indexOf({}), () => Buffer.concat([5]), () => Buffer.compare(1, 2), () => Buffer.alloc(2).swap64()]) try { print(f()) } catch (e) { print(e.name, e.code, e.message) }
###
const t = "a\ud800b😀c"; for (const e of ["utf8", "utf16le", "latin1", "ascii", "base64", "hex"]) print(e, Buffer.from(t, e), Buffer.byteLength(t, e)); print(Buffer.from([0xf0, 0x9f, 0x98]).toString(), Buffer.from([0x61, 0xff, 0x62]).toString(), Buffer.from("AAECAwQ", "base64url"), Buffer.from("a-_b+/", "base64"), Buffer.from("a=b=", "base64"))
###
const b = Buffer.from("aXbXc"); print(b.lastIndexOf("X", 2), b.lastIndexOf("X", -10), b.indexOf("X", -2), b.indexOf(""), b.indexOf("", 9), b.lastIndexOf(""), b.indexOf("X", 1.9), b.indexOf(88, 2), b.indexOf(Buffer.alloc(0)), b.includes("c", 5), Buffer.from("aabb", "utf16le").indexOf("b", 0, "utf16le"), b.indexOf("X", undefined), b.lastIndexOf("X", undefined), b.lastIndexOf("X", null), b.indexOf(344))
###
const a = new ArrayBuffer(8, { maxByteLength: 16 }), v = Buffer.from(a, 2, 4); v.write("abcd"); print(new Uint8Array(a), v.byteOffset, v.buffer === a, Buffer.from(a).length); a.resize(3); print(v.length); print(Buffer.from(new Uint16Array([1, 256])), Buffer.copyBytesFrom(new Uint16Array([1, 2, 3]), 1, 1), Buffer.of(1, 2), Buffer.from([1, 2, 3]).readUInt16BE(1))
###
print(util.inspect(Buffer.alloc(60)), util.inspect(Object.assign(Buffer.from("a"), { x: 1 })), Buffer.from("a").inspect(), String(Buffer.from("s")), Buffer.from("a") + "b", Buffer.from("ab").toJSON(), { b: Buffer.from("z") }, new Binary(Buffer.from("q")).buffer)
