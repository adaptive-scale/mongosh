console.table([() => 1, function f() {}]); console.table([{ a: () => 1 }])
###
try { load('') } catch (e) { print(e.name, e.message) }
