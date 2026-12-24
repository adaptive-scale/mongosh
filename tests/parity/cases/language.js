Promise.race([1, 2])
###
var p = Promise.resolve(3); [p]
###
[1, 2, 3].indexOf(sleep(1))
###
typeof globalThis.sleep
###
db = db.getSiblingDB('__DB__'); db.changeUserPassword('nope', 'x')
###
db = db.getSiblingDB('__DB__'); db.hasOwnProperty('foo')
###
Error.stackTraceLimit = 0; try { new Mongo('mongodb://127.0.0.1:1/?serverSelectionTimeoutMS=50').getDBs() } catch (e) { print(e.name, e.message, Object.keys(e), e.cause && e.cause.name) }
###
Iterator.from([1, 2]).take(1).toArray()
###
Promise.try(() => 5)
###
Array.fromAsync
###
RegExp.escape
###
Math.f16round
###
new ArrayBuffer(8).transfer(4)
###
'abc'.at(-1) + 'abc'.isWellFormed()
###
'\ud800'.toWellFormed()
###
/a/dg.exec('ba').indices
###
Error.captureStackTrace
###
var o = {}; o.f()
###
var o = { a: {} }; o.a.f()
###
JSON.parse('[1,2')
###
JSON.parse('"\\x"')
###
JSON.parse('{bad')
###
(1).toString(1)
###
x; let x = 1
###
db = db.getSiblingDB('__DB__'); db()
###
db = db.getSiblingDB('__DB__'); db.foo()
###
db = db.getSiblingDB('__DB__'); db.foo.bar.baz()
###
arguments
###
db = db.getSiblingDB('__DB__'); EJSON.parse('{"$ref":"a","$id":1,"$db":"d","x":1}')
###
db = db.getSiblingDB('__DB__'); db.changeUserPassword()
###
[1, [2, [3, [4]]]].flat(Infinity)
###
[1, 2, 3].toSpliced(1, 1, 'a', 'b')
###
outer: for (var i = 0; i < 3; i++) { for (var j = 0; j < 3; j++) { if (j == 1) continue outer; if (i == 2) break outer } }; [i, j]
###
String.raw`\n${1}`
###
switch (3) { case 1: print(1); default: print('d'); case 2: print(2) }
###
class A { static #c = 0; static inc() { return ++A.#c } }; A.inc(); A.inc()
###
class A { #x = 1; has(o) { return #x in o } }; new A().has(new A())
###
(123.456).toPrecision(4) + (0.00001).toPrecision(1) + (1234.5678).toExponential(2)
###
Math.round(-0.5) + Math.round(2.5) + Math.hypot(3, 4) + Math.fround(5.05) + Math.clz32(1) + Math.cbrt(27)
###
[Math.sin(1), Math.cos(1), Math.tan(1), Math.exp(1), Math.log(10), Math.pow(2, 0.5), Math.sinh(1), Math.atan2(1, 2), Math.expm1(1), Math.log1p(1)]
###
'abcabc'.lastIndexOf('c', 4) + 'abc'.substr(-2, 1) + 'abc'.substring(2, 0) + 'abc'.slice(-2)
###
isNaN('a') + ' ' + Number.isNaN('a') + isFinite('5') + Number.isInteger(5.0) + Number.isSafeInteger(2 ** 53)
###
[3, 1, 2].toSorted() + [1, 2].toReversed() + [1, 2, 3].copyWithin(0, 1) + [1, 2, 3].fill(0, 1, 2)
###
new Proxy(function () { }, { apply: () => 'app', construct: () => ({ c: 1 }) })()
###
Date.UTC(2024) + Date.UTC(99, 0) + new Date(2024, 1, 30).getMonth()
###
new Date(0).toUTCString() + new Date(0).toJSON() + new Date(0).getYear()
###
new Date(2020, 0).setMonth(13) > 0
###
new Date(2024, 0, 1, 0, 0, 0, 0.9).getMilliseconds()
###
var r = /a/g; r.test('aa'); r.lastIndex
###
'a-b_c'.split(/[-_]/) + 'x'.search(/y/) + 'aBc'.match(/[A-Z]/g) + 'abc'.match(/z/)
###
[new Set([1, 2]).union(new Set([3])), new Set([1, 2]).intersection(new Set([2])), new Set([1, 2]).difference(new Set([2])), new Set([1]).symmetricDifference(new Set([2])), new Set([1]).isSubsetOf(new Set([1])), new Set([1]).isDisjointFrom(new Set([2]))]
###
[...Iterator.from({ next() { return { done: this.i > 2, value: this.i++ } }, i: 0 }).drop(1)]
###
new Date(2024, 0, 31, 12).toDateString()
###
BigInt('0x1f') + ' ' + BigInt.asIntN(8, 255n) + ' ' + BigInt.asUintN(8, -1n) + ' ' + (7n / 2n) + ' ' + (-7n % 2n) + ' ' + 2n ** 100n
###
Symbol.dispose
###
Error.isError(new Error())
###
JSON.rawJSON('1')
###
JSON.parse('"\u0001"')
###
Reflect.construct(Date, [0]).getTime() + Reflect.has({ a: 1 }, 'a')
