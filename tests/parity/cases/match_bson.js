ObjectId({ id: 'aaaaaaaaaaaa' })
###
ObjectId({ id: 5 })
###
ObjectId.createFromHexString('abc')
###
ObjectId.createFromBase64('YW')
###
ObjectId('65a1f0c2e4b0a1b2c3d4e5f6').equals({ toHexString: () => '65a1f0c2e4b0a1b2c3d4e5f6' })
###
ObjectId.generate(5).length
###
NumberDecimal('1E')
###
NumberDecimal('E5')
###
NumberDecimal('1E-7000')
###
NumberDecimal('1.' + '1'.repeat(40))
###
NumberDecimal('')
###
NumberDecimal({})
###
NumberDecimal('1 2')
###
NumberDecimal('..5')
###
BSONRegExp('a\0b')
###
BSONRegExp('a', 'x\0')
###
BSONSymbol('a').toExtendedJSON()
###
Timestamp({ t: 'x', i: 1 })
###
Timestamp({ t: 2 ** 33, i: 1 })
###
Timestamp({ t: 1 })
###
Timestamp(5n)
###
Timestamp(true)
###
var t = Timestamp({ t: 5, i: 6 }); [t.t, t.i, t.high, t.low, t.getHighBits(), t.toString(), t.toInt(), t.compare(Timestamp({ t: 5, i: 7 }))]
###
Binary.fromBits([2])
###
Binary.fromBits([1]).toInt8Array()
###
BinData(0, 'AA==').toFloat32Array()
###
Binary.fromFloat32Array([1])
###
var b = new Binary(); b.put(5); b.put('a'); b.put([7]); [b.position, b.length(), b]
###
var b = new Binary(); b.put('ab')
###
var b = new Binary(); b.put(500)
###
var b = new Binary(); b.put({})
###
var b = new Binary(); b.write('abc', 0)
###
new Binary([1, 2, 3])
###
UUID(new Uint8Array(16))
###
UUID('00112233-4455-6677-8899-aabbccddeeff').equals('00112233-4455-6677-8899-AABBCCDDEEFF')
###
Long.fromString(5)
###
Long.fromStringStrict('abc')
###
Long.fromStringStrict(' 7')
###
Long.fromStringStrict('99999999999999999999')
###
Long.fromBytes([1, 2, 3, 4, 5, 6, 7, 8]) + ' ' + Long.fromBytesLE([1, 2, 3, 4, 5, 6, 7, 8])
###
[Long(258).toBytes(), Long(258).toBytesLE(), Long(258).toBytesBE()]
###
Long(5).divide(0)
###
Long(5).mod(0)
###
[Long(5).shiftLeft(Long(2)), Long(-5).shiftRight(1), Long(-5).shiftRightUnsigned(60), Long(5).and(4), Long(5).or(2), Long(5).xor(1), Long(5).not()]
###
[Long(5).isEven(), Long(5).isOdd(), Long(-5).isNegative(), Long(5).isPositive(), Long(0).isZero(), Long(5).eq(5), Long(5).neq(5), Long(5).ne(5), Long(5).lt(6), Long(5).gte('5')]
###
[Long(5).toUnsigned(), Long(-1).toUnsigned(), Long(-1).toUnsigned().toSigned(), Long(-1).getNumBitsAbs(), Long(5).toBigInt()]
###
[Long.MAX_VALUE, Long.MIN_VALUE, Long.MAX_UNSIGNED_VALUE, Long.ONE, Long.NEG_ONE, Long.UZERO, Long.UONE, Long.TWO_PWR_24]
###
Long({ low: 1, high: 2, unsigned: true })
###
EJSON.parse('{"$regex":"a","$options":"i"}')
###
EJSON.parse('{"$regularExpression":{"pattern":"a","options":"ix"}}')
###
EJSON.parse('{"$timestamp":{"t":1,"i":2}}')
###
EJSON.parse('{"$minKey":1}')
###
EJSON.parse('{"$undefined":true}')
###
EJSON.parse('{"$code":"x","$scope":{"a":{"$numberInt":"1"}}}')
###
EJSON.parse('{"$symbol":"a"}')
###
EJSON.parse('{"$dbPointer":{"$ref":"a","$id":{"$oid":"65a1f0c2e4b0a1b2c3d4e5f6"}}}')
###
EJSON.parse('{"$numberLong":"9223372036854775807"}', { useBigInt64: true })
###
EJSON.parse('{"$numberDecimal":"x"}')
###
EJSON.parse('{"$numberDecimal":5}')
###
EJSON.parse('{"a\\u0000b":1}')
###
EJSON.stringify(/a/g)
###
EJSON.deserialize(null)
###
bsonsize(5)
