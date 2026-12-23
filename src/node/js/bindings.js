// The bindings that need only a few lines of JavaScript. Each entry gets the
// native functions of its binding. The others have a script in `binding`.
(function (realm) {
    "use strict";
    const { unavailable, process, perIsolateSymbols, internalBinding, require: requireBuiltin } = realm;
    const { ArrayBufferIsView, ArrayPrototypeMap, Error, Float64Array, Int32Array, SafeMap, Uint32Array, Uint8Array } = realm.primordials;

    function checkInput(input) {
        if (internalBinding("types").isAnyArrayBuffer(input) || ArrayBufferIsView(input)) return input;
        const { ERR_INVALID_ARG_TYPE } = requireBuiltin("internal/errors").codes;
        throw new ERR_INVALID_ARG_TYPE("list", ["ArrayBuffer", "ArrayBufferView"], input);
    }
    function throwInvalidData(encoding) {
        const { ERR_ENCODING_INVALID_ENCODED_DATA } = requireBuiltin("internal/errors").codes;
        throw new ERR_ENCODING_INVALID_ENCODED_DATA(encoding, undefined);
    }

    return {
        __proto__: null,
        config: () => ({ hasIntl: true }),
        errors: () => ({
            noSideEffectsToString: value => String(value),
            triggerUncaughtException(error) { process.nextTick(() => { throw error; }); },
            setSourceMapsEnabled() {},
            exitCodes: { kNoFailure: 0, kGenericUserError: 1 },
        }),
        symbols: () => {
            const symbols = { ...perIsolateSymbols };
            for (const name in perIsolateSymbols) {
                if (name.endsWith("_symbol") && !name.startsWith("messaging_")) symbols[name.slice(0, -7)] = perIsolateSymbols[name];
            }
            return symbols;
        },
        trace_events: () => ({
            available: false, trace() {}, getCategoryEnabledBuffer: () => new Uint8Array(1),
        }),
        async_wrap: () => ({
            setCallbackTrampoline() {}, registerDestroyHook() {},
            pushAsyncContext() {}, popAsyncContext: () => false, clearAsyncIdStack() {}, executionAsyncResource() {},
            async_hook_fields: new Uint32Array(9), async_id_fields: new Float64Array(4),
            async_ids_stack: new Float64Array(32), execution_async_resources: [],
            constants: {
                kInit: 0, kBefore: 1, kAfter: 2, kDestroy: 3, kPromiseResolve: 4, kTotals: 5, kCheck: 6,
                kStackLength: 7, kUsesExecutionAsyncResource: 8,
                kExecutionAsyncId: 0, kTriggerAsyncId: 1, kAsyncIdCounter: 2, kDefaultTriggerAsyncId: 3,
            },
        }),
        uv({ errors }) {
            let map;
            const getErrorMap = () => map ??= new SafeMap(ArrayPrototypeMap(errors(), entry => [entry[0], [entry[1], entry[2]]]));
            return {
                getErrorMap,
                getErrorMessage: code => getErrorMap().get(code)?.[1] ?? `Unknown system error ${code}`,
            };
        },
        encoding_binding({ encodeInto, decodeUTF8 }) {
            const encodeIntoResults = new Uint32Array(2);
            return {
                encodeIntoResults,
                encodeInto(text, target) {
                    const { 0: read, 1: written } = encodeInto(text, target);
                    encodeIntoResults[0] = read;
                    encodeIntoResults[1] = written;
                },
                decodeUTF8: (input, ignoreBom, fatal) =>
                    decodeUTF8(checkInput(input), Boolean(ignoreBom), Boolean(fatal)) ?? throwInvalidData("utf-8"),
            };
        },
        icu: ({ decode, transcode }) => ({
            decode: (converter, input, flags, encoding) =>
                decode(converter, checkInput(input), flags) ?? throwInvalidData(encoding),
            transcode(source, from, to) {
                const result = transcode(source, from, to);
                return typeof result === "number" ? result : new (requireBuiltin("internal/buffer").FastBuffer)(result.buffer);
            },
        }),
        performance({ now, origin }) {
            return {
                now, milestones: new Float64Array([0, origin()]),
                constants: { NODE_PERFORMANCE_MILESTONE_TIME_ORIGIN: 0, NODE_PERFORMANCE_MILESTONE_TIME_ORIGIN_TIMESTAMP: 1 },
            };
        },
        task_queue: () => ({
            enqueueMicrotask: realm.queueMicrotask, tickInfo: new Int32Array(2), promiseRejectEvents: {},
            runMicrotasks() {}, setTickCallback() {}, setPromiseRejectCallback() {},
        }),
        diagnostics_channel: () => ({ linkNativeChannel() {}, subscribers: new Uint32Array(1) }),
        async_context_frame: () => ({
            getContinuationPreservedEmbedderData() {}, setContinuationPreservedEmbedderData() {},
        }),
        permission: () => ({ has: () => true }),
        url_pattern: () => ({ URLPattern: unavailable("URLPattern") }),
        blob() {
            const fail = () => new (unavailable("Blob"))();
            return { createBlob: fail, createBlobFromFilePath: fail, concat: fail, getDataObject: fail, storeDataObject: fail, revokeObjectURL() {} };
        },
        stream_wrap: () => ({
            WriteWrap: class WriteWrap {}, streamBaseState: new Int32Array(5),
            kReadBytesOrError: 0, kArrayBufferOffset: 1, kBytesWritten: 2, kLastWriteWasAsync: 3, kLastWriteErr: 4,
        }),
        tcp_wrap: () => ({ TCP: class TCP {} }),
        tty_wrap: () => ({
            // The streams of `process` do not come from here.
            TTY: class TTY { constructor() { throw new Error("tty.ReadStream and tty.WriteStream are not available in mongo-sh"); } },
        }),
        udp_wrap: () => ({ UDP: class UDP {} }),
        fs_event_wrap: () => ({ FSEvent: unavailable("fs.watch()") }),
    };
})
