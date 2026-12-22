db = db.getSiblingDB('__DB__'); db.c.find().readPref('nearest', [], { enabled: false }).toArray()
###
db = db.getSiblingDB('__DB__'); db.getMongo().setWriteConcern({ w: 1 }, 5)
###
db = db.getSiblingDB('__DB__'); var s = db.getMongo().startSession(); s.withTransaction()
###
db = db.getSiblingDB('__DB__'); var s = db.getMongo().startSession(); s.withTransaction(() => { s.abortTransaction() }); db.c.countDocuments()
###
db = db.getSiblingDB('__DB__'); db.getMongo().getDB()
###
db = db.getSiblingDB('__DB__'); db.getMongo().setReadPref('secondaryPreferred', [{}]); db.c.find().toArray()
###
db = db.getSiblingDB('__DB__'); db.c.find().readPref('primary', [{ nope: 'x' }])
###
db = db.getSiblingDB('__DB__'); db.c.find().readPref('nearest', 5)
###
db = db.getSiblingDB('__DB__'); const s = db.getMongo().startSession(); try { s.withTransaction(() => { s.getDatabase(db.getName()).c.insertOne({ _id: 1 }); throw new Error('stop') }) } catch (e) { print(e.message) } db.c.countDocuments()
###
db = db.getSiblingDB('__DB__'); const s = db.getMongo().startSession(); s.withTransaction(() => { }, { readConcern: 5 })
###
db = db.getSiblingDB('__DB__'); db.getMongo().startSession({ snapshot: true, causalConsistency: true })
###
db = db.getSiblingDB('__DB__'); const s = db.getMongo().startSession(); try { s.commitTransaction() } catch (e) { print(e.name, e.message) } try { s.abortTransaction() } catch (e) { print(e.name, e.message) } s.startTransaction(); try { s.startTransaction() } catch (e) { print(e.name, e.message) } s.abortTransaction(); try { s.abortTransaction() } catch (e) { print(e.name, e.message) } s.endSession(); s.endSession(); try { s.startTransaction() } catch (e) { print(e.name, e.message) } s.hasEnded()
###
db = db.getSiblingDB('__DB__'); db.setWriteConcern(5)
###
db = db.getSiblingDB('__DB__'); db.setReadPref('nope')
