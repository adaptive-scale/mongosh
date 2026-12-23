// `internalBinding('util')`.
(function (realm) {
    "use strict";
    const { privateSymbols, internalBinding, require: requireBuiltin } = realm;
    const {
        ArrayFrom, ArrayPrototypePush, MapPrototypeEntries, ObjectDefineProperty, PromisePrototypeThen,
        SetPrototypeValues,
    } = realm.primordials;

    return {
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
    };
})
