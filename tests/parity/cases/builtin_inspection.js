var m = new Map([[1, 2]]); Object.setPrototypeOf(m, null); m
###
new DataView(new ArrayBuffer(3), 1)
###
new SharedArrayBuffer(2)
###
new Map([[1, 2]]).entries()
###
new Set([1])[Symbol.iterator]()
###
var d = new Date(NaN); d.x = 1; [d, new Date(NaN)]
###
({ f() { }, g: () => { }, async h() { }, *i() { }, async *j() { }, k: class { }, l: class L { } })
###
setTimeout('print(1)', 1)
###
setTimeout()
###
setInterval(null, 1)
###
queueMicrotask(5)
