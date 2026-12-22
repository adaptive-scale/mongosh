['2024-1-1 UTC', 'Jan 1, 2024 UTC', '1/2/2024 UTC', '2024/01/02 UTC', '2024-01-01 10:00Z', '2024-01-01T24:00:00Z'].map(text => text + ' => ' + Date.parse(text))
###
['2024-01-01T00:00:00,5Z', 'Jan 32 2024 UTC', 'Foo 1 2024 UTC', '2024 Jan 5 UTC', '1 January 2024 UTC'].map(text => text + ' => ' + Date.parse(text))
###
(1e21).toString(36)
###
const c
###
new WeakRef({ a: 1 }).deref()
###
Promise.any([Promise.reject(new Error('a')), Promise.reject(new Error('b'))])
###
label: function f() { }
###
const message = f => { try { f(); return 'no error' } catch (e) { return e.name + ': ' + e.message } };
print([() => 1n + 1, () => 1n / 0n, () => BigInt('abc'), () => (1).toFixed(101), () => new Date(NaN).toISOString(), () => new Array(1.5), () => 'a'.repeat(Infinity), () => 'a'.normalize('x'), () => decodeURIComponent('%'), () => JSON.stringify(1n), () => new Uint8Array(-1), () => new Map([1]), () => Object.fromEntries(5), () => new Proxy({}, null), () => Object.create(5), () => 'abc'.replaceAll(/b/, 'x')].map(message).join('\n'))
###
const out = []; for (const m of ['setHours', 'setMinutes', 'setMonth', 'setFullYear', 'setUTCDate', 'setMilliseconds']) { const d = new Date(0); d[m](NaN); out.push(d.getTime()) } out
###
['anchor', 'fontcolor', 'fontsize', 'link'].map(m => { try { return 'x'[m]() } catch (e) { return e.name } })
