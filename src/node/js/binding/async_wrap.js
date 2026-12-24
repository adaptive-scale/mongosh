// `internalBinding('async_wrap')`: which asynchronous resource the code runs for.
(function (realm, binding) {
    "use strict";
    const { Float64Array, TypedArrayPrototypeSet, Uint32Array } = realm.primordials;

    const constants = {
        kInit: 0, kBefore: 1, kAfter: 2, kDestroy: 3, kPromiseResolve: 4, kTotals: 5, kCheck: 6,
        kStackLength: 7, kUsesExecutionAsyncResource: 8,
        kExecutionAsyncId: 0, kTriggerAsyncId: 1, kAsyncIdCounter: 2, kDefaultTriggerAsyncId: 3,
    };
    // Node's files push and pop the ids themselves, and call this when the stack is full.
    function pushAsyncContext(asyncId, triggerAsyncId) {
        const { async_hook_fields: fields, async_id_fields: ids, async_ids_stack: stack } = binding;
        const offset = 2 * fields[constants.kStackLength]++;
        if (offset >= stack.length) {
            binding.async_ids_stack = new Float64Array(2 * stack.length);
            TypedArrayPrototypeSet(binding.async_ids_stack, stack);
        }
        binding.async_ids_stack[offset] = ids[constants.kExecutionAsyncId];
        binding.async_ids_stack[offset + 1] = ids[constants.kTriggerAsyncId];
        ids[constants.kExecutionAsyncId] = asyncId;
        ids[constants.kTriggerAsyncId] = triggerAsyncId;
    }
    // This runs only when the ids do not match, which ends the process in Node.js.
    function popAsyncContext(asyncId) {
        throw new realm.primordials.Error(`async hook stack has become corrupted (expected: ${asyncId})`);
    }
    const ids = new Float64Array(4);
    ids[constants.kExecutionAsyncId] = 1;
    ids[constants.kAsyncIdCounter] = 1;
    ids[constants.kDefaultTriggerAsyncId] = -1;
    const fields = new Uint32Array(9);
    fields[constants.kCheck] = 1;
    return {
        constants, pushAsyncContext, popAsyncContext,
        async_hook_fields: fields, async_id_fields: ids, async_ids_stack: new Float64Array(32),
        execution_async_resources: [], executionAsyncResource() {}, Providers: { __proto__: null },
        clearAsyncIdStack() {
            fields[constants.kStackLength] = 0;
            binding.execution_async_resources.length = 0;
            ids[constants.kExecutionAsyncId] = ids[constants.kTriggerAsyncId] = 0;
        },
        // The hooks do not see promises, and nothing tells when a resource is garbage.
        setupHooks() {}, setCallbackTrampoline() {}, registerDestroyHook() {}, setPromiseHooks() {},
        queueDestroyAsyncId(asyncId) {
            realm.timerFunctions.setImmediate(() => realm.require("internal/async_hooks").nativeHooks.destroy(asyncId));
        },
    };
})
