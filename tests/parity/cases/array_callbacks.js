[3, 1, 2].sort(null)
###
Array.prototype.map.call('abc', x => x)
###
Array.prototype.map.call({ length: 2, 0: 1, 1: 2 }, x => x)
###
Array.prototype.map.call(null, x => x)
###
class MyArr extends Array {}; MyArr.from([1, 2]).filter(x => x > 1)
###
var m = new Map([[1, 2]]); m.forEach((v, k, mm) => { print(mm === m); if (k < 3) m.set(k + 1, 0) }); m.size
###
[1, 2].map
###
['forEach', 'map', 'some', 'every', 'filter', 'find', 'findIndex', 'findLast', 'reduce', 'reduceRight', 'sort', 'flatMap', 'flat', 'at'].map(k => k + ':' + Array.prototype[k].name + ':' + Array.prototype[k].length).join(' ')
###
const show = (label, f) => { try { print(label, f()) } catch (e) { print(label, e.name, '|', e.message) } };
show('map', () => [1].map(5));
show('forEach', () => [1].forEach(null));
show('filter', () => [1].filter(3));
show('find', () => [1].find('x'));
show('findIndex', () => [1].findIndex());
show('some', () => [1].some(1));
show('every', () => [1].every(1));
show('reduce', () => [1].reduce(3));
show('empty reduce', () => [].reduce((a, b) => a));
show('empty reduceRight', () => [].reduceRight((a, b) => a));
show('reduce on undefined', () => Array.prototype.reduce.call(undefined, x => x));
show('sort', () => [1].sort({}));
show('toSorted', () => [1].toSorted(5));
show('flatMap', () => [1].flatMap(5));
show('Map.forEach', () => new Map([[1, 2]]).forEach(3));
show('Set.forEach', () => new Set([1]).forEach('a'));
show('typed map', () => new Uint8Array([1, 2]).map(3));
