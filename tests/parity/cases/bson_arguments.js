const u = Long.fromString('200', true); for (const m of ['add', 'subtract', 'multiply', 'divide', 'modulo', 'and', 'or', 'xor']) for (const v of [-1, Infinity]) try { print(m, v, u[m](v).toString()) } catch (e) { print(m, v, e.name, e.message) }
###
for (const r of ['x', {}, true]) try { print(Long(35).toString(r)) } catch (e) { print(e.name, e.message) }
###
for (const v of [undefined, null, 5, true, { a: 1 }, [1, 2]]) for (const m of ['createFromBase64', 'createFromHexString']) try { print(m, v, EJSON.stringify(Binary[m](v))) } catch (e) { print(m, v, e.name) }
###
for (const a of [[], [1], [1, 2]]) try { print(a.length, EJSON.stringify(Timestamp.fromBits(...a))) } catch (e) { print(a.length, e.name, e.message) }
###
for (const v of [undefined, 'x', {}]) for (const T of [Long, Timestamp]) try { print(EJSON.stringify(T.fromNumber(v))) } catch (e) { print(e.name, e.message) }
###
for (const v of [undefined, NaN, Infinity, {}, [1, 2]]) try { print(Double.fromString(v)) } catch (e) { print(e.name, e.message) }
###
try { print(Int32.fromString(10n)) } catch (e) { print(e.name, e.message) } try { print(Long.fromString([])) } catch (e) { print(e.name, e.message) }
###
for (const v of [undefined, 1, true, Long(3), 10n]) try { print(Decimal128.fromStringWithRounding(v)) } catch (e) { print(e.name) }
###
for (const v of [undefined, null, 0, true, {}, Long(3)]) try { print(EJSON.stringify(new BSONRegExp(v))) } catch (e) { print(e.name) }
###
EJSON.stringify(new Binary()).length
###
for (const f of [() => NumberLong(ObjectId()), () => BinData(Long(1)), () => HexData(ObjectId()), () => UUID(Long(1)), () => DBRef(ObjectId()), () => Code(Long(1))]) try { f() } catch (e) { print(e.message) }
###
try { print(ObjectId().serializeInto([])) } catch (e) { print(e.name) } const b = ObjectId('65a1f0c2e4b0a1b2c3d4e5f6'); const o = {}; try { print(b.serializeInto(o, 0), Object.keys(o).length) } catch (e) { print(e.name) }
###
for (const v of [Symbol('s'), () => 1]) try { print(typeof EJSON.serialize(v)) } catch (e) { print(e.name) }
###
[typeof EJSON.help, Object.hasOwn(UUID, 'createFromBase64'), typeof ObjectId.prototype.setFromHex]
