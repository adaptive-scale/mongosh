Error('a').stack.split('\n')[0]
###
class MyError extends TypeError {}; new MyError('custom').stack.split('\n')[0]
###
try { null.foo } catch (e) { print(e.stack.split('\n')[0]) }
###
/(b)(c)/.test('abcd'); print([RegExp.$1, RegExp.$2, RegExp.lastMatch, RegExp['$`'], RegExp["$'"]])
###
['Math.sumPrecise', 'Uint8Array.fromBase64', 'Uint8Array.prototype.toHex', 'WebAssembly', 'Iterator.concat', 'Temporal'].map(p => p + ' ' + typeof p.split('.').reduce((o, k) => o === undefined ? o : o[k], globalThis))
###
JSON.parse('{"a":1,}')
###
JSON.parse('')
###
new RegExp('[')
###
BigInt('x')
###
let [x] = null
###
let { a } = null
###
for (const x of {}) ;
###
import('fs')
###
var text = 'b'; 'a' in text
###
print()()
###
const show = (label, f) => { try { print(label, f()) } catch (e) { print(label, e.name, '|', e.message) } };
show('trailing comma', () => JSON.parse('{"a":1,}'));
show('bad literal', () => JSON.parse('{"a":tru}'));
show('undefined', () => JSON.parse(undefined));
show('prose', () => JSON.parse('a very long string that is not json at all and goes on'));
show('bigint', () => JSON.stringify(1n));
show('class', () => { new RegExp('[') });
show('flags', () => { new RegExp('a', 'gg') });
show('matchAll', () => 'x'.matchAll(/x/));
show('replaceAll', () => 'x'.replaceAll(/x/, ''));
show('startsWith', () => 'x'.startsWith(/x/));
show('repeat', () => 'x'.repeat(-1));
show('normalize', () => 'x'.normalize('Z'));
show('fromCodePoint', () => String.fromCodePoint(-1));
show('decode', () => decodeURIComponent('%'));
show('encode', () => encodeURI('\ud800'));
###
const show = (label, f) => { try { print(label, f()) } catch (e) { print(label, e.name, '|', e.message) } };
show('mix', () => 1n + 1);
show('divide', () => 1n / 0n);
show('exponent', () => 2n ** -1n);
show('unary', () => +1n);
show('Math', () => Math.max(1n));
show('fraction', () => BigInt(1.5));
show('string', () => BigInt('x'));
show('toFixed', () => (1).toFixed(101));
show('toPrecision', () => (1).toPrecision(0));
show('array', () => new Array(-1));
show('typed', () => new Uint8Array(-1));
show('alignment', () => new Uint16Array(new ArrayBuffer(3)));
show('view', () => new DataView(new ArrayBuffer(1)).getInt32(0));
show('with', () => [1].with(9, 1));
show('date', () => new Date(NaN).toISOString());
###
const show = (label, f) => { try { print(label, f()) } catch (e) { print(label, e.name, '|', e.message) } };
show('freeze push', () => Object.freeze([1]).push(2));
show('freeze define', () => Object.defineProperty(Object.freeze({}), 'a', { value: 1 }));
show('getter', () => Object.defineProperty({}, 'a', { get: 5 }));
show('proto', () => Object.setPrototypeOf(Object.preventExtensions({}), {}));
show('cycle', () => { const a = {}; a.__proto__ = a });
show('create', () => Object.create(5));
show('fromEntries', () => Object.fromEntries([5]));
show('Map entry', () => new Map([5]));
show('Set', () => new Set(5));
show('WeakMap', () => new WeakMap().set(1, 1));
show('WeakSet', () => new WeakSet().add('a'));
show('symbol', () => Symbol() + '');
show('keyFor', () => Symbol.keyFor('a'));
show('proxy', () => new Proxy(1, {}));
show('ownKeys', () => Reflect.ownKeys(1));
show('receiver', () => Map.prototype.get.call({}, 1));
show('getTime', () => Date.prototype.getTime.call({}));
show('promise', () => new Promise(5));
###
const show = (label, f) => { try { print(label, f()) } catch (e) { print(label, e.name, '|', e.message) } };
show('private', () => { class A { #p; static t(o) { return o.#p } }; A.t({}) });
show('call class', () => { class A {}; A() });
show('extends', () => { class A extends 5 {} });
show('super', () => { class A {}; class B extends A { constructor() { this.x = 1 } }; new B() });
show('new number', () => new 5);
show('new method', () => new Math.max());
show('not iterable', () => { for (const x of 5); });
show('spread', () => [...5]);
show('instanceof', () => 1 instanceof ({}));
show('generator', () => { const g = (function* () { g.next() })(); g.next() });
show('call void', () => (void 0)());
show('call string', () => 'abc'());
