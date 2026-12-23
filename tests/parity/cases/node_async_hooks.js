// parity: nodb cwd=node/files
require("./async_context.js")(print)
###
const { AsyncResource, createHook, executionAsyncId, triggerAsyncId } = require("async_hooks"); const events = []; const hook = createHook({ init(id, type, trigger, resource) { if (type === "MINE") events.push([type, typeof resource]) }, before() { events.push("before") }, after() { events.push("after") }, trackPromises: false }); const r = (hook.enable(), new AsyncResource("MINE")); const result = r.runInAsyncScope((a, b) => [a + b, executionAsyncId() === r.asyncId(), triggerAsyncId() === r.triggerAsyncId()], null, 1, 2); hook.disable(); print(result, events)
###
const { AsyncResource, executionAsyncId } = require("async_hooks"); const outer = executionAsyncId(); const same = []; const nest = Function("AsyncResource", "executionAsyncId", "same", "return function nest(n) { const r = new AsyncResource('DEEP'); r.runInAsyncScope(() => { if (n) nest(n - 1); same.push(executionAsyncId() === r.asyncId()) }) }")(AsyncResource, executionAsyncId, same); nest(40); print(same.length, same.every(Boolean), executionAsyncId() === outer)
###
const h = require("async_hooks"); print(Object.keys(h)); for (const f of [() => new h.AsyncResource(), () => h.createHook({ init: 1 }), () => new h.AsyncLocalStorage(1), () => h.AsyncResource.bind(1)]) try { f() } catch (e) { print(e.name, e.code, e.message) }
