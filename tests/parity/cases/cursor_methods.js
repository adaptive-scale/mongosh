db = db.getSiblingDB('__DB__'); db.c.explain().insertOne({})
###
db = db.getSiblingDB('__DB__'); var w = db.c.watch(); w.close(); w.next()
###
db = db.getSiblingDB('__DB__'); db.c.watch([{ $foo: 1 }])
###
db = db.getSiblingDB('__DB__'); db.c.find().sort([]).toArray()
###
db = db.getSiblingDB('__DB__'); db.c.find().sort({ a: { $meta: 'textScore' } }).toArray()
###
db = db.getSiblingDB('__DB__'); db.c.find().maxAwaitTimeMS('x')
###
db = db.getSiblingDB('__DB__'); db.c.find({}, {}, { readPreference: { mode: 'secondary' }, comment: 'x', hint: '_id_', allowDiskUse: true, let: { a: 1 } }).toArray()
###
db = db.getSiblingDB('__DB__'); db.c.aggregate([]).sort({ a: 1 }).toArray()
###
db = db.getSiblingDB('__DB__'); db.c.explain().findOne({ a: 1 }, { a: 1 }).command
###
db = db.getSiblingDB('__DB__'); db.c.explain().findOneAndDelete({}).ok + db.c.explain().findOneAndUpdate({}, { $set: { a: 1 } }).ok + db.c.explain().findOneAndReplace({}, { a: 1 }).ok + db.c.explain().findAndModify({ remove: true }).ok
###
db = db.getSiblingDB('__DB__'); db.c.explain().updateOne({}, {})
###
db = db.getSiblingDB('__DB__'); db.c.find().min({ _id: 1 }).toArray()
###
db = db.getSiblingDB('__DB__'); db.c.find().skip(-1).toArray()
###
db = db.getSiblingDB('__DB__'); db.c.find().modifiers()
###
db = db.getSiblingDB('__DB__'); db.c.find({ a: { $regex: /x/i, $options: 'm' } }).toArray()
###
db = db.getSiblingDB('__DB__'); db.c.find().hint(5).toArray()
###
db = db.getSiblingDB('__DB__'); db.c.aggregate([{ $count: 'n' }]).next()
###
db = db.getSiblingDB('__DB__'); db.c.insertMany([{ _id: 1 }, { _id: 2 }]); db.c.find().length()
###
db = db.getSiblingDB('__DB__'); db.c.find({ $where: 'x(' }).toArray()
###
db = db.getSiblingDB('__DB__'); db.c.insertMany([{ _id: 1, a: 5 }]); db.c.find(null).toArray()
###
db = db.getSiblingDB('__DB__'); db.c.insertMany([{ _id: 1, a: 5 }]); db.c.find().min({ a: 1 }).toArray()
###
db = db.getSiblingDB('__DB__'); db.c.insertMany([{ _id: 1, a: 5 }]); db.c.find().collation({ locale: 'xx' }).toArray()
###
db = db.getSiblingDB('__DB__'); db.c.find().addOption(3)
###
db = db.getSiblingDB('__DB__'); db.c.find().explain('foo')
###
db = db.getSiblingDB('__DB__'); var w = db.c.watch(); db.c.insertOne({ _id: 1 }); w.next().documentKey
###
db = db.getSiblingDB('__DB__'); db.c.insertMany([{ _id: 1 }, { _id: 2 }, { _id: 3 }]); var c = db.c.find().map(d => d._id == 1 ? null : d._id); [c.next(), c.hasNext(), c.next()]
###
db = db.getSiblingDB('__DB__'); db.c.insertMany([{ _id: 1 }, { _id: 2 }]); Promise.all([1, 2].map(async i => db.c.findOne({ _id: i })))
###
db = db.getSiblingDB('__DB__'); db.c.find({}, 1).toArray()
###
db = db.getSiblingDB('__DB__'); db.c.insertOne({ _id: 1, a: 1 }); db.c.find({}, { 'a': { $foo: 1 } }).toArray()
###
db = db.getSiblingDB('__DB__'); db.c.find({ s: { $regex: '(' } }).toArray()
###
db = db.getSiblingDB('__DB__'); db.watch('x')
###
db = db.getSiblingDB('__DB__'); db.c.insertOne({ _id: 1, a: 2, b: 3 }); db.c.explain('executionStats').find({}, { b: 1, _id: 0 }).finish().executionStats.executionStages.stage
###
db = db.getSiblingDB('__DB__'); db.c.insertOne({ _id: 1 }); const c = db.c.find(); c.next(); try { c.sort({ a: 1 }) } catch (e) { print(e.name, e.message) } try { c.limit(1) } catch (e) { print(e.name, e.message) } try { c.batchSize(1) } catch (e) { print(e.name, e.message) }
###
db = db.getSiblingDB('__DB__'); db.c.find({}).sort({ a: { $meta: 'nope' } }).toArray()
###
db = db.getSiblingDB('__DB__'); db.c.insertOne({ _id: 1 }); db.c.find().tailable().next()
###
db = db.getSiblingDB('__DB__'); db.c.watch([], { resumeAfter: { _data: 'zz' } }).tryNext()
###
db = db.getSiblingDB('__DB__'); db.c.watch([{ $nope: 1 }])
###
// batchSize() looks at the current flags of the cursor, the other three only at the options of find().
db = db.getSiblingDB('__DB__');
db.createCollection('capped', { capped: true, size: 4096 });
db.capped.insertMany([{ _id: 1 }, { _id: 2 }]);
const cursors = {
    method: () => db.capped.find().tailable(),
    flag: () => db.capped.find().addOption(2),
    option: () => db.capped.find({}, {}, { tailable: true }),
    normal: () => db.capped.find(),
};
for (const [kind, open] of Object.entries(cursors)) {
    for (const [name, value] of [['batchSize', 1], ['batchSize', 'x'], ['limit', 1], ['skip', 1], ['skip', 'x'], ['sort', { $natural: 1 }]]) {
        try { print(kind, name, open()[name](value).constructor.name) } catch (e) { print(kind, name, e.name, e.message) }
    }
}
print(db.capped.find().tailable().skip(1).tryNext(), db.capped.find().tailable().limit(1).tryNext());
