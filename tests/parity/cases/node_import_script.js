// parity: nodb cwd=node/base
import("b").then(m => print(m.default)).catch(e => print(e.name, e.code, e.message))
