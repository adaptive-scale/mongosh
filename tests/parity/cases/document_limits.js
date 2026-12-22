// This string-only payload plus its int32 _id occupies exactly 16 MiB.
const c = db.getSiblingDB("__DB__").c;
const payloadLength = 16 * 1024 * 1024 - 22;
for (const extra of [0, 1]) {
    const doc = {_id: extra + 1, s: "x".repeat(payloadLength + extra)};
    try {
        print(bsonsize(doc), c.insertOne(doc).acknowledged);
    } catch (error) {
        print(bsonsize(doc), error.code, error.message);
    }
}
print(c.find({}, {_id: 1}).toArray());
