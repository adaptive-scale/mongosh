Error.stackTraceLimit = 0; print(new Error('m'))
###
Error.stackTraceLimit = 0; print(Object.assign(new Error('m'), { code: 5, extra: { a: 1 } }))
###
Error.stackTraceLimit = 0; print(new Error('m', { cause: new Error('c') }))
###
Error.stackTraceLimit = 0; print(new AggregateError([new Error('a'), 1], 'agg'))
###
Error.stackTraceLimit = 0; console.log(new Error('m'), 1)
###
Error.stackTraceLimit = 0; class ValidationError extends TypeError { constructor(m) { super(m); this.field = 'f' } }; [new ValidationError('bad')]
###
print(Object.assign(new Error('m'), { stack: 'my stack' }))
###
var e = new Error('m'); e.stack = undefined; print(e.message, e.stack)
###
var e = new Error('x'); print(Object.getOwnPropertyNames(e), delete e.stack, e.stack)
###
EJSON.stringify(Object.assign(new Error('m'), { stack: 'my stack', code: 1 }))
###
Error.stackTraceLimit = 0; Object.setPrototypeOf(new Error('x'), null)
###
Error.stackTraceLimit = 0; print(Object.create(new Error('m')))
###
print(Object.defineProperty(new Error('m'), 'message', { get() { throw 1 } }))
###
throw { name: 'X', message: 'fake' }
###
throw undefined
###
var s = 'a\u001b[31mred\u0007'; s
###
throw 'x\u0007y'
