Int32.fromString('5.5')
###
Int32.fromString('99999999999')
###
Double.fromString('')
###
Double.fromString('abc')
###
[ObjectId.isValid('x'), ObjectId.isValid(5), ObjectId.isValid(null), ObjectId.isValid('65a1f0c2e4b0a1b2c3d4e5f6'), ObjectId.isValid(new Uint8Array(12))]
###
NumberDecimal('1E99999999999')
###
NumberDecimal('0E99999999999')
###
NumberDecimal('5').bytes
###
Binary.fromInt8Array(null)
###
BinData(9, 'JwE=')
###
BinData(9, 'JwAB')
###
var b = new Binary(); b.write(new Uint8Array([1, 2, 3]), 0); [b.read(1, 1), b.value()]
###
new Binary(5)
###
new Binary(new Uint8Array(16), 3).toUUID()
###
[UUID.isValid('x'), UUID.isValid('00112233-4455-6677-8899-aabbccddeeff'), UUID.isValid('00112233-4455-4677-8899-aabbccddeeff'), UUID.isValid(5)]
