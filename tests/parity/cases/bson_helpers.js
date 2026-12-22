const bytes = new Uint8Array([0, 0x80, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]).subarray(1);
for (const name of ["fromBytesBE", "fromBytesLE"]) {
  for (const unsigned of [false, true]) {
    const value = Long[name](bytes, unsigned);
    print(name, value.unsigned, value.toString());
  }
}
for (const args of [
  ["-9223372036854775808"], ["18446744073709551615", true], ["+000FF", 16],
  ["9223372036854775808"], ["18446744073709551616", true], ["-0"], [" 42"], ["12z"],
]) {
  try {
    print(Long.fromStringStrict(...args).toString());
  } catch (error) {
    print(error.name, error.message);
  }
}
###
for (const flags of ["miis", "gy", null, 0, 7]) {
  try {
    print(JSON.stringify(BSONRegExp.parseOptions(flags)));
  } catch (error) {
    print(error.name, error.message);
  }
}
const id = ObjectId("ABCDEFABCDEFABCDEFABCDEF");
print(typeof ObjectId.cacheHexString, typeof id.isCached());
id.constructor.cacheHexString = true;
try {
  const cached = ObjectId("ABCDEFABCDEFABCDEFABCDEF");
  print(id.isCached(), cached.isCached(), cached.toHexString());
  print(id.toHexString(), id.isCached());
  const bytes = new Uint8Array(4);
  print(id.serializeInto(bytes, 2), Array.from(bytes).join(","));
  print(ObjectId.createFromBase64("ASNFZ4mrze8BI0Vn").toHexString());
  try {
    ObjectId.createFromBase64("AAA");
  } catch (error) {
    print(error.name, error.message);
  }
} finally {
  delete id.constructor.cacheHexString;
}
void 0;
