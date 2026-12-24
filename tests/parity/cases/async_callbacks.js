class A { constructor() { this.x = sleep(1) } }; new A()
###
class A { constructor() { return this.init() } init() { sleep(1); return { z: 1 } } }; new A()
###
function F() { sleep(1); this.a = 1 }; print(new F())
###
[3, 1, 2].sort((a, b) => { sleep(1); return a - b })
###
[3, 1, 2].toSorted((a, b) => { sleep(1); return a - b })
###
new Uint8Array([2, 1]).sort((a, b) => { sleep(1); return a - b })
###
function* g() { yield sleep(1) }; [...g()]
###
'abc'.replace(/b/, () => { sleep(1); return 'X' })
###
'abab'.replaceAll('b', () => { sleep(1); return 'X' })
###
Array.from([1, 2], x => { sleep(1); return x * 2 })
###
JSON.stringify({ a: 1 }, (k, v) => { sleep(1); return v })
###
JSON.parse('{"a":1}', (k, v) => { sleep(1); return v })
###
JSON.stringify({ toJSON() { sleep(1); return 5 } })
###
class B { static x = sleep(1) }; B
###
class B { x = sleep(1) }; new B()
###
class B { static { sleep(1); print('in') } }; 1
###
var o = { toString() { sleep(1); return 's' } }; '' + o
###
var o = { valueOf() { sleep(1); return 4 } }; o * 2
###
var o = { [Symbol.toPrimitive]() { sleep(1); return 4 } }; +o
###
var o = { set x(v) { sleep(1); this.y = v } }; o.x = 3; print(o.y)
###
new Proxy({}, { get(t, k) { sleep(1); return 7 } }).foo
###
Object.groupBy([1, 2, 3], x => { sleep(1); return x % 2 ? 'o' : 'e' })
###
Map.groupBy([1, 2], x => { sleep(1); return x })
###
[1, 2, 3].findLast(x => { sleep(1); return x < 3 })
###
[1, 2, 3].findLastIndex(x => { sleep(1); return x < 3 })
###
[1, 2].values().map(x => { sleep(1); return x }).toArray()
###
[1, 2].values().filter(x => { sleep(1); return x > 1 }).toArray()
###
label: for (const x of [1, 2, 3]) { for (;;) { sleep(1); if (x == 2) break label; continue label } }; 'done'
