db = db.getSiblingDB('__DB__'); db.c.insertOne({ _id: 0 }); const s = db.getMongo().startSession(); const c = s.getDatabase(db.getName()).c; s.startTransaction({ readConcern: { level: 'snapshot' }, writeConcern: { w: 'majority' } }); c.insertOne({ _id: 1 }); try { print(c.find({}, {}, { readConcern: { level: 'local' } }).toArray().length) } catch (e) { print(e.name, e.message) } s.abortTransaction()
###
db = db.getSiblingDB('__DB__'); db.c.insertOne({ _id: 0 }); const s = db.getMongo().startSession(); const c = s.getDatabase(db.getName()).c; s.startTransaction(); try { c.find().readPref('secondary').toArray() } catch (e) { print(e.name, e.message) } s.abortTransaction()
###
db = db.getSiblingDB('__DB__'); db.c.createIndex({ a: 1 }); try { db.c.hideIndex() } catch (e) { print(e.name, e.message) } try { db.c.unhideIndex() } catch (e) { print(e.name, e.message) }
###
db = db.getSiblingDB('__DB__'); for (const f of [() => db.setProfilingLevel('x'), () => db.setLogLevel('x'), () => db.stats('x')]) try { print(f().ok) } catch (e) { print(e.name, e.message) }
