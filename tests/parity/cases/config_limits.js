// parity: serial
config.reset('maxTimeMS'); db = db.getSiblingDB('__DB__'); db.c.insertMany([{ _id: 1 }, { _id: 2 }, { _id: 3 }]); config.set('maxTimeMS', 50); try { print(db.c.find({ $where: 'sleep(300) || true' }).toArray().length) } catch (e) { print(e.codeName) } finally { config.reset('maxTimeMS') }
###
config.reset('maxTimeMS'); db = db.getSiblingDB('__DB__'); db.c.insertMany([{ _id: 1 }, { _id: 2 }, { _id: 3 }]); config.set('maxTimeMS', 50); try { print(db.c.updateMany({ $where: 'sleep(300) || true' }, { $set: { a: 1 } }).modifiedCount) } catch (e) { print(e.codeName) } finally { config.reset('maxTimeMS') }
###
config.set('maxTimeMS', 'x')
###
config.set('maxTimeMS', -1)
###
config.set('showStackTraces', 'x')
###
config.set('enableTelemetry', 5)
###
config.set('inspectDepth')
###
['browser', 'disableLogging', 'logRetentionDays', 'snippetAutoload', 'updateURL'].map(name => config.set(name, 'x')).concat(config.reset('browser')).join('\n')
