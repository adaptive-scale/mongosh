// Non-array inputs to fromBytes follow coercion rather than an object-only signature.
for (const method of ["fromBytes", "fromBytesLE", "fromBytesBE"]) {
    for (const input of [0, -1, "12345678", true, new Uint8Array([1, 2]), [1, 2, 3, 4, 5, 6, 7, 8]]) {
        try {
            print(method, typeof input, Long[method](input).toString());
        } catch (error) {
            print(method, typeof input, error.name);
        }
    }
}
###
// Long parsing accepts prefixes and accumulates long radix-specific strings with wraparound.
for (const [text, radix] of [[" 5", 10], ["0x10", 16], ["123tail", 10], ["18446744073709551615", 2], ["123tail99", 10], ["0x123456789", 16], ["-123456789", 10]]) {
    print(text, radix, Long.fromString(text, radix).toString());
}
###
for (const [label, run] of [
    ["fractional radix", () => Long(5).toString(2.5)],
    ["invalid radix", () => Long(5).toString(1)],
    ["fromValue bigint", () => Long.fromValue(5n)],
    ["fromBigInt string", () => Long.fromBigInt("5")],
    ["zero times null", () => Long.ZERO.mul(null)],
    ["nonzero times null", () => Long.ONE.mul(null)],
    ["signed overflow", () => Long.fromBigInt(9223372036854775808n)],
    ["unsigned maximum", () => Long.fromBigInt(-1n, true)]
]) {
    try {
        print(label, run().toString());
    } catch (error) {
        print(label, error.name);
    }
}
###
// Exact parsing rejects an absent coefficient.
for (const text of ["", ".", "e3", "0e3", "-0", "0", "-.0", "Infinity"]) {
    try {
        print(JSON.stringify(text), Decimal128.fromString(text).toString());
    } catch (error) {
        print(JSON.stringify(text), error.name);
    }
}
###
// Binary packs bit arrays and handles scalar or string arguments separately.
for (const input of [123, true, "101", [1, 0, 1], new Int8Array([1, 0, 1]), [true], {length: 2, 0: 0, 1: 1}]) {
    try {
        const binary = Binary.fromBits(input);
        print(typeof input, binary.toString("hex"));
    } catch (error) {
        print(typeof input, error.name);
    }
}
###
// BSON binary subtypes are unsigned bytes, even when supplied as arbitrary numbers.
for (const subtype of [-1, 256, 1.5, NaN, 128, "2", true, 2n]) {
    try {
        const binary = Binary.createFromHexString("abcd", subtype);
        print(String(subtype), binary.sub_type, EJSON.stringify(binary));
    } catch (error) {
        print(String(subtype), error.name);
    }
}
###
for (const input of [[1, 2], "ab", 123, new Uint8Array([1, 2]), new Int8Array([1, 2]), null]) {
    const binary = Binary.createFromHexString("000000");
    try {
        binary.write(input, 1);
        print(typeof input, binary.toString("hex"));
    } catch (error) {
        print(typeof input, error.name);
    }
}
###
for (const padding of [-1, 0, 7, 8]) {
    try {
        const binary = Binary.fromPackedBits(new Uint8Array([128]), padding);
        print(padding, binary.toString("hex"));
    } catch (error) {
        print(padding, error.name);
    }
}
for (const padding of [0, 1]) {
    try {
        print("empty", padding, Binary.fromPackedBits(new Uint8Array(), padding).toString("hex"));
    } catch (error) {
        print("empty", padding, error.name);
    }
}
###
for (const args of [[1], [1, 2]]) {
    try {
        const ts = Timestamp.fromBits(...args);
        print(args.length, ts.getHighBits(), ts.getLowBits());
    } catch (error) {
        print(args.length, error.name);
    }
}
###
for (const pattern of [undefined, null, 5, "abc"]) {
    try {
        const re = BSONRegExp(pattern, "mi");
        print(typeof pattern, re.pattern, re.options);
    } catch (error) {
        print(typeof pattern, error.name);
    }
}
###
// Canonical round trips preserve BSON type and precision; relaxed Long parsing loses both.
const original = {long: Long("9007199254740993"), double: Double(5), decimal: Decimal128("5.00"),
    binary: Binary.createFromHexString("8001", 128), timestamp: Timestamp(10, 20)};
const canonical = EJSON.stringify(original, {relaxed: false});
print("canonical", EJSON.stringify(EJSON.parse(canonical, {relaxed: false}), {relaxed: false}) === canonical);
const relaxed = EJSON.parse(EJSON.stringify(original));
print("relaxed", typeof relaxed.long, String(relaxed.long), typeof relaxed.double);
###
// These ties round to the nearest even coefficient in both directions.
for (const text of ["1.2345678901234567890123456789012345", "1.2345678901234567890123456789012355"]) {
    print(Decimal128.fromStringWithRounding(text).toString());
}
###
for (const value of ["abcdefghijkl", "507f1f77bcf86cd799439011", new Uint8Array(12)]) {
    print(typeof value, ObjectId.isValid(value));
}
