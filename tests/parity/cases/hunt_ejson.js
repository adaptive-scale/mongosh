print(EJSON.stringify({ d: new Date(-1), e: new Date(253402300800000), f: new Date(0) }))
###
EJSON.parse('{"$date":"nope"}')
###
EJSON.parse('{"$uuid":"zz"}')
###
EJSON.parse('{"$binary":"AA==","$type":"00"}')
###
EJSON.parse('{"$numberLong":"abc"}')
###
EJSON.stringify({ a: 1 }, { relaxed: false }, 2)
###
bsonsize({ a: undefined, b: () => 1 })
