// Plain arrays must not silently become empty Binary vectors.
for (const [factory, values] of [
  ["fromInt8Array", [1, 2]],
  ["fromFloat32Array", [1.5]],
  ["fromPackedBits", [1, 0]],
]) {
  for (const [label, input] of [["array", values], ["empty array", []], ["object", {}]]) {
    try {
      print(factory, label, Binary[factory](input).length());
    } catch (error) {
      print(factory, label, error.name, error.code);
    }
  }
}
###
// Typed array slices retain their contents through EJSON and a server round-trip.
const c = db.getSiblingDB("__DB__").vectors;
const vectors = {
  signed: Binary.fromInt8Array(new Int8Array([0, -128, -2, 127]).subarray(1)),
  floats: Binary.fromFloat32Array(new Float32Array([0, 1.5, -2, 0.5]).subarray(1)),
  packed: Binary.fromPackedBits(new Uint8Array([0, 0xb0]).subarray(1), 4),
};
function printVectors(doc) {
  print(Array.from(doc.signed.toInt8Array()).join(","));
  print(Array.from(doc.floats.toFloat32Array()).join(","));
  print(Array.from(doc.packed.toBits()).join(","));
}
printVectors(EJSON.parse(EJSON.stringify(vectors)));
c.insertOne({_id: 1, ...vectors});
printVectors(c.findOne({_id: 1}));
print("empty typed arrays",
  Binary.fromInt8Array(new Int8Array()).length(),
  Binary.fromFloat32Array(new Float32Array()).length(),
  Binary.fromPackedBits(new Uint8Array()).length());
###
print(Binary.fromPackedBits(new Uint8Array([255])));
print(Binary.fromPackedBits(new Uint8Array([255]), 1));
###
const bytes = [1, 2, 3, 4, 5, 6, 7, 8];
for (const method of ["fromBytesLE", "fromBytesBE"]) {
  print(method, typeof Long[method], Long[method] ? Long[method](bytes).toString() : "missing");
}
print("fromStringStrict", typeof Long.fromStringStrict);
if (Long.fromStringStrict) {
  print(Long.fromStringStrict("ff", false, 16).toString());
  try {
    Long.fromStringStrict("12z");
  } catch (error) {
    print(error.name);
  }
}
###
const digits = "0.12345678901234567890123456789012345";
for (const method of ["fromString", "fromStringWithRounding"]) {
  try {
    print(method, Decimal128[method](digits).toString());
  } catch (error) {
    print(method, error.name);
  }
}
###
for (const input of [
  '{"$binary":{"base64":"ABEiM0RVZneImaq7zN3u/w==","subType":"04"}}',
  '{"$uuid":"00112233-4455-6677-8899-aabbccddeeff"}',
]) {
  const value = EJSON.parse(input);
  print(value.constructor.name, value.sub_type, EJSON.stringify(value));
}
###
for (const regex of [/ab+c/i, /ab+c/g, /ab+c/y]) {
  try {
    print(String(regex), JSON.stringify(EJSON.serialize(regex)));
  } catch (error) {
    print(String(regex), error.name);
  }
}
###
for (const [label, encode] of [
  ["Latin-1", () => btoa("é")],
  ["Unicode", () => btoa("✓")],
  ["invalid base64", () => atob("???")],
]) {
  try {
    print(label, JSON.stringify(encode()));
  } catch (error) {
    print(label, error.name);
  }
}
###
const c = db.getSiblingDB("__DB__").bounds;
c.insertOne({_id: 1, min: new MinKey(), max: new MaxKey()});
const value = c.findOne({_id: 1});
print(EJSON.stringify({min: value.min, max: value.max}));
###
try {
  print(EJSON.stringify({date: ISODate(12345678901234567890)}));
} catch (error) {
  print(error.name);
}
