// The JavaScript parts of `internalBinding`. Each entry gets the native functions
// of its binding.
(function (realm) {
    "use strict";
    const {
        unavailable, native, process, primordials, privateSymbols, perIsolateSymbols, perContext, internalBinding,
        require: requireBuiltin,
    } = realm;
    const {
        ArrayFrom, ArrayPrototypeMap, ArrayPrototypePush, Float64Array, Int32Array, MapPrototypeEntries,
        MathAbs, MathMax, MathTrunc, ObjectDefineProperty, PromisePrototypeThen, SafeMap, SetPrototypeValues,
        Uint32Array, Uint8Array,
    } = primordials;
    const shellTimers = native.timerFunctions;

    function checkInput(input) {
        if (internalBinding("types").isAnyArrayBuffer(input) || primordials.ArrayBufferIsView(input)) return input;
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
        messaging: () => ({
            ...perContext,
            setDeserializerCreateObjectFunction() {},
            structuredClone: native.script("clone")({ require: requireBuiltin, internalBinding, primordials, perContext }),
        }),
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
        util: () => ({
            constants: {
                kPending: 0, kRejected: 2, ALL_PROPERTIES: 0, ONLY_ENUMERABLE: 2, SKIP_SYMBOLS: 16,
                kDisallowCloneAndTransfer: 0, kTransferable: 1, kCloneable: 2,
            },
            privateSymbols,
            isInsideNodeModules: () => false,
            markPromiseAsHandled(promise) { PromisePrototypeThen(promise, undefined, () => {}); },
            constructSharedArrayBuffer: size => new SharedArrayBuffer(size),
            previewEntries(value, isIterator) {
                const { isMap, isSet } = internalBinding("types");
                let entries = [];
                if (isMap(value)) {
                    for (const { 0: key, 1: item } of ArrayFrom(MapPrototypeEntries(value))) ArrayPrototypePush(entries, key, item);
                } else if (isSet(value)) {
                    entries = ArrayFrom(SetPrototypeValues(value));
                }
                // The engine cannot show the rest of an iterator without advancing it.
                return isIterator ? [entries, false] : entries;
            },
            defineLazyProperties(target, id, keys, enumerable = true) {
                for (const key of keys) {
                    let value, loaded = false;
                    ObjectDefineProperty(target, key, {
                        __proto__: null, enumerable, configurable: true,
                        get: ObjectDefineProperty(function () {
                            if (!loaded) { value = requireBuiltin(id)[key]; loaded = true; }
                            ObjectDefineProperty(target, key, {
                                __proto__: null, value, enumerable, configurable: true, writable: true,
                            });
                            return value;
                        }, "name", { __proto__: null, value: key }),
                        set: ObjectDefineProperty(function (replacement) {
                            ObjectDefineProperty(target, key, {
                                __proto__: null, value: replacement, enumerable, configurable: true, writable: true,
                            });
                        }, "name", { __proto__: null, value: key }),
                    });
                }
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
        url({ parse, update, pathToFileURL }) {
            const urlComponents = new Uint32Array(9);
            const invalid = (input, base) => {
                const { ERR_INVALID_URL } = requireBuiltin("internal/errors").codes;
                return new ERR_INVALID_URL(input, base);
            };
            return {
                urlComponents,
                parse(input, base, raise) {
                    const href = parse(urlComponents, input, base);
                    if (href === undefined && raise) throw invalid(input, base);
                    return href;
                },
                update: (href, action, value) => update(urlComponents, href, action, value) ?? false,
                pathToFileURL(path, windows, host) {
                    const href = pathToFileURL(urlComponents, path, windows, host);
                    if (href === undefined) throw invalid(path);
                    return href;
                },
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
        timers() {
            // Node's timers wait on one timer of the shell.
            const { now } = internalBinding("performance");
            const immediateInfo = new Uint32Array(3);
            let timer, referenced = false, immediate, callbacks;
            const getCallbacks = () => callbacks ??= requireBuiltin("internal/timers").getTimerCallbacks(() => {});
            const getLibuvNow = () => MathTrunc(now());
            function scheduleTimer(delay) {
                shellTimers.clearTimeout(timer);
                timer = shellTimers.setTimeout(() => {
                    timer = undefined;
                    const next = getCallbacks().processTimers(getLibuvNow());
                    if (next !== 0) scheduleTimer(MathAbs(next) - getLibuvNow());
                }, MathMax(delay, 1));
                if (!referenced) timer.unref();
            }
            function scheduleImmediate() {
                immediate ??= shellTimers.setImmediate(() => {
                    immediate = undefined;
                    try {
                        getCallbacks().processImmediate();
                    } finally {
                        if (immediateInfo[0] > 0) scheduleImmediate();
                    }
                });
            }
            return {
                immediateInfo, timeoutInfo: new Int32Array(1), getLibuvNow, scheduleTimer,
                toggleTimerRef(value) {
                    referenced = value;
                    if (value) timer?.ref();
                    else timer?.unref();
                },
                toggleImmediateRef(value) { if (value) scheduleImmediate(); },
            };
        },
        performance({ now, origin }) {
            return {
                now, milestones: new Float64Array([0, origin()]),
                constants: { NODE_PERFORMANCE_MILESTONE_TIME_ORIGIN: 0, NODE_PERFORMANCE_MILESTONE_TIME_ORIGIN_TIMESTAMP: 1 },
            };
        },
        process_methods({ time, memory, resources, changeDirectory }) {
            // Node's wrappers read the results from these arrays.
            const hrtimeBuffer = new Uint32Array(3);
            const wholeTime = new primordials.BigUint64Array(hrtimeBuffer.buffer, 0, 1);
            const fill = (target, values) => { for (let index = 0; index < target.length; index++) target[index] = values[index]; };
            return {
                hrtimeBuffer,
                hrtime() {
                    const { 0: seconds, 1: nanoseconds } = time();
                    hrtimeBuffer[0] = seconds / 0x100000000;
                    hrtimeBuffer[1] = seconds;
                    hrtimeBuffer[2] = nanoseconds;
                },
                hrtimeBigInt() {
                    const { 0: seconds, 1: nanoseconds } = time();
                    wholeTime[0] = primordials.BigInt(seconds) * 1000000000n + primordials.BigInt(nanoseconds);
                },
                cpuUsage: target => fill(target, resources()),
                resourceUsage: target => fill(target, resources()),
                memoryUsage: target => fill(target, memory()),
                rss: () => memory()[0],
                chdir(directory) {
                    const error = changeDirectory(directory);
                    if (error !== undefined) throw error;
                },
            };
        },
        task_queue: () => ({
            enqueueMicrotask: native.queueMicrotask, tickInfo: new Int32Array(2), promiseRejectEvents: {},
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
    };
})
