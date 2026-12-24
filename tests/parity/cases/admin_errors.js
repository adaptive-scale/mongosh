db = db.getSiblingDB('__DB__'); db.getSiblingDB('a b')
###
db = db.getSiblingDB('__DB__'); db.grantRolesToUser('nope', ['read'])
###
db = db.getSiblingDB('__DB__'); db.printCollectionStats()
###
db = db.getSiblingDB('__DB__'); db.getReplicationInfo().configuredLogSizeMB > 0
###
db = db.getSiblingDB('__DB__'); db.printSecondaryReplicationInfo()
###
db = db.getSiblingDB('__DB__'); db.printSlaveReplicationInfo()
###
db = db.getSiblingDB('__DB__'); db.getLastErrorObj()
###
db = db.getSiblingDB('__DB__'); db.stats({ freeStorage: 1 }).freeStorageSize
###
db = db.getSiblingDB('__DB__'); db.printCollectionStats(0)
###
db = db.getSiblingDB('__DB__'); db.printCollectionStats('x')
###
db = db.getSiblingDB('__DB__'); db.updateUser('z', { passwordDigestor: 'foo' })
###
db = db.getSiblingDB('__DB__'); db.auth({ user: 'x', pwd: 'y', digestPassword: true })
###
db = db.getSiblingDB('__DB__'); db.updateUser('nope', {})
###
db = db.getSiblingDB('__DB__'); db.dropRole('nope')
###
db = db.getSiblingDB('__DB__'); db.grantPrivilegesToRole('nope', [])
###
db = db.getSiblingDB('__DB__'); db.runCommand(5)
###
db = db.getSiblingDB('__DB__'); db.c.validate({ full: true }).ok
###
db = db.getSiblingDB('__DB__'); db.auth()
###
db = db.getSiblingDB('__DB__'); db.auth({ user: 'x', pwd: 'y', mechanism: 'z' })
###
db = db.getSiblingDB('__DB__'); db.grantRolesToUser('x', [])
###
rs.addArb()
###
db = db.getSiblingDB('__DB__'); db.adminCommand({ fsync: 1, lock: false }).ok
###
db = db.getSiblingDB('__DB__'); db.stats(-1)
###
db = db.getSiblingDB('__DB__'); db.updateUser('nouser', { pwd: 'x' })
