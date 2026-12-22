db = db.getSiblingDB('__DB__'); db.c.insertOne({ _id: 0 }, { writeConcern: { w: 'majority' } }); const s = db.getMongo().startSession(); const c = s.getDatabase(db.getName()).c; s.startTransaction({ readConcern: { level: 'snapshot' }, writeConcern: { w: 'majority' } }); c.insertOne({ _id: 1 }); try { print(c.find({}, {}, { readConcern: { level: 'local' } }).toArray().length) } catch (e) { print(e.name, e.message) } s.abortTransaction()
###
db = db.getSiblingDB('__DB__'); db.c.insertOne({ _id: 0 }); const s = db.getMongo().startSession(); const c = s.getDatabase(db.getName()).c; s.startTransaction(); try { c.find().readPref('secondary').toArray() } catch (e) { print(e.name, e.message) } s.abortTransaction()
###
db = db.getSiblingDB('__DB__'); db.c.createIndex({ a: 1 }); try { db.c.hideIndex() } catch (e) { print(e.name, e.message) } try { db.c.unhideIndex() } catch (e) { print(e.name, e.message) }
###
db = db.getSiblingDB('__DB__'); for (const f of [() => db.setProfilingLevel('x'), () => db.setLogLevel('x'), () => db.stats('x')]) try { print(f().ok) } catch (e) { print(e.name, e.message) }
###
db = db.getSiblingDB('__DB__'); try { print(db.runCommand(5)) } catch (e) { print(e.name, e.message) } try { print(rs.add(5)) } catch (e) { print(e.name, e.message) }
###
db = db.getSiblingDB('__DB__'); db.c.insertMany([{ a: 1 }, { a: 1 }]); try { print(db.c.count({ a: 1 }, { limit: 'x' })) } catch (e) { print(e.name, e.message) }
###
db = db.getSiblingDB('__DB__'); db.c.insertMany([{ _id: 1 }, { _id: 2 }]); const b = db.c.initializeOrderedBulkOp(); try { b.find({}).update({ a: 1 }); b.execute() } catch (e) { print(e.name, e.message) } db.c.find().toArray()
###
db = db.getSiblingDB('__DB__'); try { print(db.c.isCapped()) } catch (e) { print(e.name, e.message) }
###
db = db.getSiblingDB('__DB__'); try { print(db.c.updateSearchIndex('x')) } catch (e) { print(e.name, e.message) }
###
db = db.getSiblingDB('__DB__'); try { const w = db.watch('x'); w.close() } catch (e) { print(e.name, e.message) }
###
db = db.getSiblingDB('__DB__'); const s = db.getMongo().startSession(); s.endSession(); try { s.startTransaction(); print('started') } catch (e) { print(e.name, e.message) } s.hasEnded()
###
db = db.getSiblingDB('__DB__'); try { sh.addShard(5); print('no error') } catch (e) { print(e.name, e.message) } try { sh.moveChunk('a.b', {}, 5); print('no error') } catch (e) { print(e.name, e.message) }
###
db = db.getSiblingDB('__DB__'); print(sh.enableAutoSplit().acknowledged)
###
db = db.getSiblingDB('__DB__'); const s = db.getMongo().startSession(); try { s.withTransaction(() => {}, { readConcern: 5 }); print('no error') } catch (e) { print(e.name) }
