print(typeof hoist); { function hoist() {} }
###
function f() { try { return 1 } finally { print('fin') } }; f()
###
var o = { a: null }; o?.a?.b.c.d
###
class A { a = 1; b = this.a + 1; ['c' + 1] = 3 }; new A()
###
class A { static async *[Symbol.asyncIterator]() {} }; typeof A[Symbol.asyncIterator]
###
(function f() { return typeof f.caller })()
###
Object.getOwnPropertyNames(function f(a, b) {})
###
class Q { m() { } }; Q.toString()
###
Math.max.toString()
###
new Date(0).toTimeString().includes('(')
###
console.table([Symbol('x'), 5n, () => 1])
