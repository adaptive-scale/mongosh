Object.prototype.toJSON = () => 'tj'; JSON.stringify({ a: 1 }) + EJSON.stringify({ a: 1 })
###
db = db.getSiblingDB('__DB__'); Object.prototype.toBSON = function () { return { hacked: 1 } }; db.c.insertOne({ _id: 1 }); db.c.find().toArray()
###
Date.prototype.toISOString = () => 'nope'; [new Date(0), EJSON.stringify(new Date(0))]
###
Date.now = () => 5; [Date.now(), new Date().getFullYear() > 2000, ObjectId().getTimestamp().getFullYear() > 2000]
###
db = db.getSiblingDB('__DB__'); Date = 5; db.c.insertOne({ _id: 1, d: ISODate('2020-01-01') }); db.c.findOne()
###
db = db.getSiblingDB('__DB__'); JSON = undefined; db.c.insertOne({ _id: 1 }); print(db.c.findOne()); EJSON.stringify({ a: 1 })
###
JSON.stringify = () => 'js'; EJSON.stringify({ a: 1 })
###
RegExp.prototype.toString = () => 'rx'; [/a/]
###
Function.prototype.toString = () => 'fn'; [class A { }, () => 1]
###
db = db.getSiblingDB('__DB__'); Object.assign = () => { throw new Error('as') }; db.c.insertOne({ _id: 1 }); db.c.findOne()
###
Object.entries = Object.keys = () => []; ({ a: 1 })
###
db = db.getSiblingDB('__DB__'); Error = undefined; db.c.find({ $foo: 1 }).toArray()
###
db = db.getSiblingDB('__DB__'); db.getCollection = () => 'g'; db.c
###
db = db.getSiblingDB('__DB__'); Object.keys(db.c).length + '|' + Object.keys(db).length
###
db = db.getSiblingDB('__DB__'); for (const k in db.c) { print(k); break }
###
db = db.getSiblingDB('__DB__'); const seen = []; const proxied = new Proxy(db, { get(target, key, receiver) { if (typeof key === 'string' && !key.startsWith('_')) seen.push(key); return Reflect.get(target, key, receiver) } });
db = proxied; print(db === proxied, db.runCommand({ ping: 1 }).ok, seen);
print(db.getName(), db.getSiblingDB('__DB__') === proxied, db.c.insertOne({ _id: 1 }).acknowledged, db.c.countDocuments());
###
const session = db.getMongo().startSession(); new Proxy(session, {}).endSession(); session.hasEnded()
