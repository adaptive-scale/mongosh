print(__filename.split('/').pop())
###
exit(-1)
###
console.group('g'); console.log('in'); console.groupEnd(); console.log('out')
###
exit(true)
###
exit(null)
###
btoa('é€')
###
globalThis.process = undefined; print(1); 5
###
db = db.getSiblingDB('__DB__'); Object.getPrototypeOf(db).hello2 = function () { return this.getName().length > 1 }; [db.hello2(), db.getSiblingDB('x').hello2()]
###
DBCollection.prototype.x = 1
###
DB.prototype
