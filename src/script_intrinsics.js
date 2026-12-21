(() => {
    const NativeSymbol = globalThis.Symbol;
    const stringify = JSON.stringify;
    const getDescriptor = Object.getOwnPropertyDescriptor;
    const prototypeOf = Object.getPrototypeOf;
    const isArray = Array.isArray;
    const apply = Reflect.apply;

    function Symbol(description = undefined) {
        if (new.target) throw new TypeError("Symbol is not a constructor");
        return NativeSymbol(description);
    }
    Object.defineProperties(Symbol, Object.getOwnPropertyDescriptors(NativeSymbol));
    Object.defineProperty(NativeSymbol.prototype, "constructor", {
        value: Symbol, writable: true, configurable: true,
    });
    globalThis.Symbol = Symbol;

    function className(object) {
        const prototype = prototypeOf(object);
        if (!prototype) return "";
        return getDescriptor(prototype, "constructor")?.value?.name || "Object";
    }

    function edge(parent, key) {
        return isArray(parent) ? `index ${key}` : `property '${key}'`;
    }

    function circularError(stack, keys, start, key) {
        const lines = [
            "Converting circular structure to JSON",
            `    --> starting at object with constructor '${className(stack[start])}'`,
        ];
        for (let i = start + 1; i < stack.length; ++i) {
            if (i - start > 2 && i < stack.length - 1) {
                if (i - start === 3) lines.push("    |     ...");
                continue;
            }
            lines.push(`    |     ${edge(stack[i - 1], keys[i])} -> object with constructor '${className(stack[i])}'`);
        }
        lines.push(`    --- ${edge(stack[stack.length - 1], key)} closes the circle`);
        return new TypeError(lines.join("\n"));
    }

    const methods = {
        stringify(value, replacer, space) {
            // Keep the native property-list rules for an array replacer.
            if (isArray(replacer)) return stringify(value, replacer, space);
            const stack = [];
            const keys = [];
            const hasReplacer = typeof replacer === "function";
            return stringify(value, function (key, item) {
                if (hasReplacer) item = apply(replacer, this, [key, item]);
                while (stack.length && stack[stack.length - 1] !== this) {
                    stack.pop();
                    keys.pop();
                }
                if (item !== null && typeof item === "object") {
                    const start = stack.indexOf(item);
                    if (start >= 0) throw circularError(stack, keys, start, key);
                    stack.push(item);
                    keys.push(key);
                }
                return item;
            }, space);
        },
    };
    JSON.stringify = methods.stringify;
})();
