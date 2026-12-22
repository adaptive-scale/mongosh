db = db.getSiblingDB('__DB__'); db.c.insertOne({ _id: 1, b: BinData(0, 'AA==') }); [db.c.findOne().b instanceof BinData, BinData(0, 'AA==') instanceof BinData, UUID() instanceof UUID, HexData(0, '00') instanceof HexData]
###
db = db.getSiblingDB('__DB__'); db.c.insertOne({ _id: 1, a: [1] }); const a = db.c.findOne().a; [a instanceof Array, Array.isArray(a), a.constructor === Array]
