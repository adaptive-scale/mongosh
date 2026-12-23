// `structuredClone()`. The algorithm is that of the HTML standard, with the
// messages of V8.
(function (options) {
    "use strict";
    const { require, internalBinding, primordials, perContext } = options;
    const {
        ArrayBufferIsView, ArrayBufferPrototypeGetByteLength, ArrayBufferPrototypeSlice, ArrayBufferPrototypeTransfer,
        ArrayFrom, ArrayIsArray, ArrayPrototypePush, BigIntPrototypeValueOf, BooleanPrototypeValueOf, DataView,
        DatePrototypeGetTime, Error, EvalError, FunctionPrototypeToString, MapPrototypeEntries, MapPrototypeSet,
        NumberPrototypeValueOf, Object, ObjectDefineProperty, ObjectKeys, ObjectPrototypeHasOwnProperty,
        ObjectPrototypeToString, RangeError, ReferenceError, RegExp, RegExpPrototypeGetFlags, RegExpPrototypeGetSource,
        SafeMap, SafeSet, SetPrototypeAdd, SetPrototypeValues, String, StringPrototypeValueOf, SymbolIterator,
        SyntaxError, TypedArrayPrototypeGetSymbolToStringTag, TypeError, URIError,
    } = primordials;
    const types = internalBinding("types");
    const errors = { __proto__: null, Error, EvalError, RangeError, ReferenceError, SyntaxError, TypeError, URIError };
    const refuse = description => { throw new perContext.DOMException(`${description} could not be cloned.`, "DataCloneError"); };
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
        if (neverCloned(value)) refuse(types.isProxy(value) ? "#<Object>" : ObjectPrototypeToString(value));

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

    return function structuredClone(value, options) {
        const { codes } = require("internal/errors");
        if (arguments.length === 0) throw new codes.ERR_MISSING_ARGS("The value argument must be specified");
        const transfer = [];
        if (options !== undefined && options !== null) {
            if (typeof options !== "object") throw new codes.ERR_INVALID_ARG_TYPE("options", "Object", options);
            const list = options.transfer;
            if (list !== undefined && list !== null) {
                if (typeof list[SymbolIterator] !== "function") {
                    throw new codes.ERR_INVALID_ARG_TYPE("options.transfer", "iterable", list);
                }
                const unique = new SafeSet();
                for (const item of list) {
                    if (!types.isArrayBuffer(item)) throw new codes.ERR_INVALID_TRANSFER_OBJECT();
                    if (item.detached || unique.has(item)) {
                        throw new perContext.DOMException("An ArrayBuffer is detached and could not be cloned.", "DataCloneError");
                    }
                    unique.add(item);
                    ArrayPrototypePush(transfer, item);
                }
            }
        }
        const copy = clone(value, new SafeMap());
        // The copy is complete, so the originals can give up their memory.
        for (const buffer of transfer) ArrayBufferPrototypeTransfer(buffer);
        return copy;
    };
})
