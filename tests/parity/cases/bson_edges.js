const read = value => { db = db.getSiblingDB('__DB__'); db.c.drop(); db.c.insertOne({_id: 1, value}); return db.c.aggregate([{$project: {keys: {$map: {input: {$objectToArray: '$value'}, in: '$$this.k'}}}}]).toArray()[0].keys; };
print([DBRef('c', 1, 'd', {$id: 5}), DBRef('c', 1, 'd', {$ref: 'z', $db: 'y', extra: 1}), DBRef('c', 1, undefined, {$id: 9}), DBRef('c', 1, 'd', {$id: undefined})].map(read)); db.dropDatabase();
###
db = db.getSiblingDB('__DB__'); db.c.insertMany([{_id: 1}, {_id: 2, ref: {$ref: 'c', $id: 1, $db: null}}, {_id: 3, ref: {$ref: 'c', $id: 1, $db: 'other'}}]); print(db.c.find().toArray()); db.dropDatabase();
###
for (const parts of [{t: 2147483648, i: 1}, {t: 4294967295, i: 4294967295}, {t: 1, i: 2147483648}]) { const text = EJSON.stringify({ts: Timestamp(parts)}, {relaxed: false}); const {ts} = EJSON.parse(text, {relaxed: false}); print(text, ts.t, ts.i); }
###
for (const text of ['2024-01-01T24:00:00Z', '2024-01-01T24:00Z', '2024-01-01T24:30:00Z', '2024-01-01T24:00:01Z', '2024-01-01T24:00:00.001Z', '20240101T243000Z', '2024-01-01T23:59:59+24:00', '2024-01-01T23:59:59+23:59']) { try { print(ISODate(text).toISOString()); } catch (error) { print(error.message); } }
###
const bytes = new Uint8Array(16).map((_, index) => index + 1).buffer; for (const view of [new DataView(bytes, 0, 12), new DataView(bytes, 3, 12), new Uint16Array(bytes, 2, 6), new Uint32Array(bytes, 4, 3), new Float32Array(bytes, 0, 3), new Uint8Array(bytes, 4, 12)]) print(ObjectId(view).toHexString()); for (const view of [new Uint16Array(12), new DataView(bytes, 0, 5), bytes]) print(ObjectId.isValid(view));
###
for (const time of [253402300799999, 253402300800000, 253402318799999, 253402318800000, 8640000000000000]) { const date = new Date(time); print(date.toLocaleString('en-US', {timeZone: 'UTC'}), date.toLocaleDateString('en-US', {timeZone: 'America/New_York', dateStyle: 'full'}), EJSON.stringify(date)); }
