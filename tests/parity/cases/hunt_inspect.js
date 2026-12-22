({ __proto__: Date.prototype })
###
Object.assign(new Date(0), { a: 1 })
###
Object.setPrototypeOf(new Date(0), null)
###
Object.setPrototypeOf(new Map([[1, 2]]), null)
###
new Map([[1, { a: 1 }]]).entries()
###
new Map([[1, 2]]).keys()
###
new Set([1, 2]).values()
###
new DataView(new ArrayBuffer(2))
###
new SharedArrayBuffer(2)
###
[function* j() {}, async function* k() {}, { *m() {} }]
###
({ [Symbol.for('nodejs.util.inspect.custom')](d, o) { return Object.keys(o).sort().join() } })
