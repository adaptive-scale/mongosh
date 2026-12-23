// `internalBinding('messaging')`, which has `structuredClone()`. The algorithm
// is that of the HTML standard, with the messages of V8.
(function (realm) {
    "use strict";
    const { require, internalBinding, primordials, perContext } = realm;
    const {
        ArrayBufferIsView, ArrayBufferPrototypeGetByteLength, ArrayBufferPrototypeSlice, ArrayBufferPrototypeTransfer,
        ArrayFrom, ArrayIsArray, BigIntPrototypeValueOf, BooleanPrototypeValueOf, DataView,
        DatePrototypeGetTime, Error, EvalError, FunctionPrototypeToString, MapPrototypeEntries, MapPrototypeSet,
        NumberPrototypeValueOf, Object, ObjectDefineProperty, ObjectKeys, ObjectPrototypeHasOwnProperty,
        ObjectPrototypeToString, RangeError, ReferenceError, RegExp, RegExpPrototypeGetFlags, RegExpPrototypeGetSource,
        SafeMap, SafeSet, SetPrototypeAdd, SetPrototypeValues, String, StringPrototypeValueOf, SymbolIterator,
        SyntaxError, TypedArrayPrototypeGetSymbolToStringTag, TypeError, URIError,
    } = primordials;
    const types = internalBinding("types");
    const errors = { __proto__: null, Error, EvalError, RangeError, ReferenceError, SyntaxError, TypeError, URIError };
    const fail = message => { throw new perContext.DOMException(message, "DataCloneError"); };
    const refuse = description => fail(`${description} could not be cloned.`);
    const neverCloned = value =>
        types.isPromise(value) || types.isProxy(value) || types.isWeakMap(value) || types.isWeakSet(value) ||
        types.isGeneratorObject(value) || types.isMapIterator(value) || types.isSetIterator(value) ||
        ObjectPrototypeToString(value) === "[object WeakRef]";

    function clone(value, seen) {
        if (typeof value === "symbol") refuse(String(value));
        if (typeof value === "function") refuse(FunctionPrototypeToString(value));
        if (value === null || typeof value !== "object") return value;
        const known = seen.get(value);
        if (known !== undefined) return known;
        const remember = copy => { seen.set(value, copy); return copy; };

        if (types.isBoxedPrimitive(value)) {
            if (types.isNumberObject(value)) return remember(Object(NumberPrototypeValueOf(value)));
            if (types.isStringObject(value)) return remember(Object(StringPrototypeValueOf(value)));
            if (types.isBooleanObject(value)) return remember(Object(BooleanPrototypeValueOf(value)));
            if (types.isBigIntObject(value)) return remember(Object(BigIntPrototypeValueOf(value)));
            refuse("Object");
        }
        if (types.isDate(value)) return remember(new primordials.Date(DatePrototypeGetTime(value)));
        if (types.isRegExp(value)) return remember(new RegExp(RegExpPrototypeGetSource(value), RegExpPrototypeGetFlags(value)));
        if (types.isArrayBuffer(value)) {
            if (value.detached) fail("An ArrayBuffer is detached and could not be cloned.");
            return remember(ArrayBufferPrototypeSlice(value, 0, ArrayBufferPrototypeGetByteLength(value)));
        }
        if (types.isSharedArrayBuffer(value)) return remember(value);
        if (ArrayBufferIsView(value)) {
            // Views on one buffer share it in the copy too.
            const buffer = clone(value.buffer, seen);
            const name = TypedArrayPrototypeGetSymbolToStringTag(value);
            if (name === undefined) return remember(new DataView(buffer, value.byteOffset, value.byteLength));
            return remember(new primordials[name](buffer, value.byteOffset, value.length));
        }
        if (types.isMap(value)) {
            const copy = remember(new primordials.Map());
            for (const entry of ArrayFrom(MapPrototypeEntries(value))) {
                MapPrototypeSet(copy, clone(entry[0], seen), clone(entry[1], seen));
            }
            return copy;
        }
        if (types.isSet(value)) {
            const copy = remember(new primordials.Set());
            for (const item of ArrayFrom(SetPrototypeValues(value))) SetPrototypeAdd(copy, clone(item, seen));
            return copy;
        }
        if (types.isNativeError(value)) {
            const copy = remember(new (errors[value.name] ?? Error)());
            for (const name of ["stack", "message", "cause"]) {
                if (!ObjectPrototypeHasOwnProperty(value, name) && name !== "stack") continue;
                const part = name === "cause" ? clone(value.cause, seen) : String(value[name]);
                ObjectDefineProperty(copy, name, { __proto__: null, value: part, writable: true, configurable: true });
            }
            return copy;
        }
        if (neverCloned(value)) refuse(ObjectPrototypeToString(value));

        const copy = remember(ArrayIsArray(value) ? new primordials.Array(value.length) : {});
        for (const key of ObjectKeys(value)) {
            // An earlier getter may have removed the property.
            if (!ObjectPrototypeHasOwnProperty(value, key)) continue;
            ObjectDefineProperty(copy, key, {
                __proto__: null, value: clone(value[key], seen), writable: true, enumerable: true, configurable: true,
            });
        }
        return copy;
    }

    /** The buffers in the `transfer` option, which move to the copy. */
    function readTransfer(options, codes) {
        if (options === undefined || options === null) return [];
        if (typeof options !== "object") {
            const error = new TypeError("Failed to execute 'structuredClone': Options cannot be converted to a dictionary");
            error.code = "ERR_INVALID_ARG_TYPE";
            throw error;
        }
        const list = options.transfer;
        if (list === undefined || list === null) return [];
        if (typeof list[SymbolIterator] !== "function") {
            throw new codes.ERR_INVALID_ARG_TYPE("options.transfer", "iterable", list);
        }
        const buffers = new SafeSet();
        for (const item of list) {
            if (!types.isArrayBuffer(item)) fail("Found invalid value in transferList.");
            if (item.detached || buffers.has(item)) fail("An ArrayBuffer is detached and could not be cloned.");
            buffers.add(item);
        }
        return buffers;
    }

    function structuredClone(value, options) {
        const { codes } = require("internal/errors");
        if (arguments.length === 0) throw new codes.ERR_MISSING_ARGS("The value argument must be specified");
        const transfer = readTransfer(options, codes);
        const copy = clone(value, new SafeMap());
        // The copy is complete, so the originals can give up their memory.
        for (const buffer of transfer) ArrayBufferPrototypeTransfer(buffer);
        return copy;
    }

    return { ...perContext, setDeserializerCreateObjectFunction() {}, structuredClone };
})
