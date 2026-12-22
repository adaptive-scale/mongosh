new Array(200).fill(1)
###
var t = setTimeout(() => print('no'), 10); clearTimeout(t); t.refresh(); sleep(30); 'end'
###
var t = setTimeout(() => print('x'), 5); clearTimeout(+t); sleep(20); 'e'
###
throw ({message:'only'})
###
throw ({code:1,codeName:'Z',message:'q',name:'MongoServerError'})
###
print(({code:1,codeName:'Z',message:'q',name:'MongoServerError'}))
###
var e=({code:1,codeName:'Z',message:'q',name:'MongoServerError'}); ({e})
###
printjson(({code:1,codeName:'Z',message:'q',name:'MongoServerError'}))
###
EJSON.stringify(({code:1,codeName:'Z',message:'q',name:'MongoServerError'}))
###
throw (()=>1)
###
throw (new Date(0))
###
throw (Object.assign(new Error('m'),{errInfo:{a:{b:{c:{d:1}}}}}))
###
throw (Object.assign(new Error('m'),{result:{a:1}}))
###
({ aaaaaaaaaaaaaaaaaaaaaaaaaaaa: 1, bbbbbbbbbbbbbbbbbbbbbbbbbbbbb: 2, ccccccccccccc: 3 })
###
({ aaaaaaaaaaaaaaaaaaaaaaaaaaaa: 1, bbbbbbbbbbbbbbbbbbbbbbbbbbbbb: 2, cccccccccccccccc: 3 })
###
({ toString: null })
###
({ constructor: null, a: 1 })
###
console.table([{ a: 1, b: 2 }], ['b']); console.table([{ a: 1 }], []); console.table([{ a: 1 }], 'a')
###
setTimeout(() => { print('kept') }, 2 ** 31); sleep(20)
###
load(5)
###
load(() => 1)
###
load('')
###
sleep()
###
console.dir({ a: 1 }, { showHidden: true })
###
console.table([{ a: 1 }], 5)
###
new Date(0).toISOString() + new Date(0).tojson
###
bsonsize()
