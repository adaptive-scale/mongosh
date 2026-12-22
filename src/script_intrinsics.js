(() => {
    const NativeSymbol = globalThis.Symbol;
    const stringify = JSON.stringify;
    const getDescriptor = Object.getOwnPropertyDescriptor;
    const prototypeOf = Object.getPrototypeOf;
    const define = Object.defineProperty;
    const isArray = Array.isArray;
    const apply = Reflect.apply;
    const construct = Reflect.construct;
    const NativeSyntaxError = SyntaxError;
    const NativeRegExp = globalThis.RegExp;
    const regexpExec = NativeRegExp.prototype.exec;
    const stringSlice = String.prototype.slice;

    function replaceMethod(object, name, method) {
        define(object, name, { value: method, writable: true, configurable: true });
    }

    const functionToString = Function.prototype.toString;
    replaceMethod(Function.prototype, "toString", {
        toString() {
            const source = apply(functionToString, this, []);
            const tail = "{\n    [native code]\n}";
            return source.endsWith(tail) ? source.slice(0, -tail.length) + "{ [native code] }" : source;
        },
    }.toString);

    let lastMatch = null;
    let regexpInput = "";
    replaceMethod(NativeRegExp.prototype, "exec", {
        exec(subject) {
            const match = apply(regexpExec, this, [subject]);
            if (match !== null) {
                lastMatch = match;
                regexpInput = match.input;
            }
            return match;
        },
    }.exec);
    const regexpProperties = {
        input: () => regexpInput,
        $_: () => regexpInput,
        lastMatch: () => lastMatch?.[0] ?? "",
        "$&": () => lastMatch?.[0] ?? "",
        lastParen: () => lastMatch?.length > 1 ? lastMatch[lastMatch.length - 1] ?? "" : "",
        leftContext: () => lastMatch ? apply(stringSlice, lastMatch.input, [0, lastMatch.index]) : "",
        rightContext: () => lastMatch ? apply(stringSlice, lastMatch.input, [lastMatch.index + lastMatch[0].length]) : "",
    };
    regexpProperties["$`"] = regexpProperties.leftContext;
    regexpProperties["$'"] = regexpProperties.rightContext;
    regexpProperties["$+"] = regexpProperties.lastParen;
    for (let index = 1; index <= 9; ++index) {
        regexpProperties["$" + index] = () => lastMatch?.[index] ?? "";
    }
    for (const [name, get] of Object.entries(regexpProperties)) {
        define(NativeRegExp, name, {
            get,
            set: name === "input" || name === "$_" ? value => { regexpInput = `${value}`; } : () => {},
            configurable: true,
        });
    }

    // QuickJS rejects a missing attribute value where the specification stringifies it.
    for (const name of ["anchor", "fontcolor", "fontsize", "link"]) {
        const createHtml = String.prototype[name];
        replaceMethod(String.prototype, name, {
            [name](value) {
                return apply(createHtml, this, [`${value}`]);
            },
        }[name]);
    }

    const parse = JSON.parse;
    replaceMethod(JSON, "parse", {
        parse(text, reviver) {
            text = `${text}`;
            try {
                return parse(text, reviver);
            } catch (error) {
                if (!(error instanceof NativeSyntaxError)) throw error;
                const match = apply(regexpExec, /^Expected property name or '\}' in JSON at position ([0-9]+)/, [error?.message]);
                if (match && apply(stringSlice, text, [0, Number(match[1])]).trimEnd().endsWith(",")) {
                    error.message = error.message.replace("Expected property name or '}'", "Expected double-quoted property name");
                }
                throw error;
            }
        },
    }.parse);

    const NativeBigInt = BigInt;
    globalThis.BigInt = new Proxy(NativeBigInt, {
        apply(target, receiver, args) {
            try {
                return apply(target, receiver, args);
            } catch (error) {
                if (typeof args[0] === "string" && error instanceof NativeSyntaxError) {
                    error.message = `Cannot convert ${args[0]} to a BigInt`;
                }
                throw error;
            }
        },
    });
    replaceMethod(NativeBigInt.prototype, "constructor", globalThis.BigInt);

    function createRegExp(target, receiver, args, newTarget) {
        try {
            return newTarget ? construct(target, args, newTarget) : apply(target, receiver, args);
        } catch (error) {
            const [pattern, flags = ""] = args;
            if (error instanceof NativeSyntaxError && error.message === "unexpected end" && typeof pattern === "string" && typeof flags === "string") {
                let depth = 0;
                for (let index = 0; index < pattern.length; ++index) {
                    if (pattern[index] === "\\") ++index;
                    else if (pattern[index] === "[" && (depth === 0 || flags.includes("v"))) ++depth;
                    else if (pattern[index] === "]" && depth) --depth;
                }
                if (depth) error.message = `Invalid regular expression: /${pattern}/${flags}: Unterminated character class`;
            }
            throw error;
        }
    }
    globalThis.RegExp = new Proxy(NativeRegExp, {
        apply: createRegExp,
        construct(target, args, newTarget) {
            return createRegExp(target, undefined, args, newTarget);
        },
    });
    replaceMethod(NativeRegExp.prototype, "constructor", globalThis.RegExp);

    const NativeDate = Date;
    const dateParse = NativeDate.parse;
    const months = "jan feb mar apr may jun jul aug sep oct nov dec".split(" ");
    function normalizeDate(text) {
        const monthDay = apply(regexpExec, /^\s*([a-z]+)[ ,]+([0-9]{1,2})[ ,]+[0-9]{4}(?:\s+(?:utc|gmt))?\s*$/i, [text]);
        if (monthDay && (!months.includes(monthDay[1].slice(0, 3).toLowerCase()) ||
            Number(monthDay[2]) < 1 || Number(monthDay[2]) > 31)) return undefined;
        if (apply(regexpExec, /[Tt][0-9]{2}:[0-9]{2}:[0-9]{2},[0-9]+/, [text])) return undefined;
        const dateTime = apply(regexpExec, /^\s*([0-9]{4}-[0-9]{2}-[0-9]{2})\s+([0-9]{2}:[0-9]{2}[^\s]*)\s*$/, [text]);
        return dateTime ? dateTime[1] + "T" + dateTime[2] : text;
    }
    replaceMethod(NativeDate, "parse", {
        parse(text) {
            const normalized = normalizeDate(`${text}`);
            return normalized === undefined ? NaN : dateParse(normalized);
        },
    }.parse);
    globalThis.Date = new Proxy(NativeDate, {
        construct(target, args, newTarget) {
            if (args.length === 1 && typeof args[0] === "string") {
                args = [normalizeDate(args[0]) ?? NaN];
            }
            return construct(target, args, newTarget);
        },
    });
    replaceMethod(NativeDate.prototype, "constructor", globalThis.Date);

    const NativeWeakRef = WeakRef;
    const dereference = NativeWeakRef.prototype.deref;
    const enqueueMicrotask = queueMicrotask;
    const kept = new Set();
    const keep = Set.prototype.add;
    const clear = Set.prototype.clear;
    let clearScheduled = false;
    function keepThroughJob(value) {
        apply(keep, kept, [value]);
        if (!clearScheduled) {
            clearScheduled = true;
            enqueueMicrotask(() => {
                apply(clear, kept, []);
                clearScheduled = false;
            });
        }
    }
    globalThis.WeakRef = class WeakRef extends NativeWeakRef {
        constructor(value) {
            super(value);
            keepThroughJob(value);
        }
        deref() {
            const value = apply(dereference, this, []);
            if (value !== undefined) keepThroughJob(value);
            return value;
        }
    };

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
