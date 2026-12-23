// Runs Node's own library files. The caller passes the native functions, and
// gets back the loader for builtin modules.
(function (native, process) {
    "use strict";
    const { source, createBinding, hasSource, publicModules } = native;

    // Node keeps private symbols off the objects that carry them. An accessor
    // over a WeakMap gives the same result without private engine support.
    const privateSymbols = { __proto__: null };
    for (const name of [
        "arrow_message_private_symbol", "decorated_private_symbol", "transfer_mode_private_symbol",
        "untransferable_object_private_symbol",
    ]) {
        const symbol = Symbol(`node:${name}`);
        const values = new WeakMap();
        Object.defineProperty(Object.prototype, symbol, {
            __proto__: null,
            get() { return Object(this) === this ? values.get(this) : undefined; },
            set(value) { values.set(this, value); },
        });
        privateSymbols[name] = symbol;
    }
    const perIsolateSymbols = { __proto__: null };
    for (const name of [
        "fs_use_promises_symbol", "async_id_symbol", "messaging_deserialize_symbol",
        "messaging_transfer_symbol", "messaging_clone_symbol", "messaging_transfer_list_symbol", "owner_symbol",
        "resource_symbol", "trigger_async_id_symbol",
    ]) {
        perIsolateSymbols[name] = Symbol(name);
    }

    const primordials = {};
    const perContext = {};
    for (const id of ["primordials", "domexception"]) {
        source(`internal/per_context/${id}`)(
            perContext, primordials, privateSymbols, perIsolateSymbols);
    }
    const { ArrayPrototypeIncludes, ObjectAssign, ObjectDefineProperty, ReflectApply, SafeMap } = primordials;

    /** A class for something that Node has and mongo-sh does not. */
    const unavailable = name => class {
        constructor() { throw new primordials.Error(`${name} is not available in mongo-sh`); }
    };
    /** What the scripts in `binding` and `library` can use. */
    const realm = {
        unavailable, process, primordials, privateSymbols, perIsolateSymbols, perContext, internalBinding,
        require: requireBuiltin, script: native.script,
        timerFunctions: native.timerFunctions, queueMicrotask: native.queueMicrotask,
    };

    const smallBindings = native.script("bindings")(realm);
    const bindings = new SafeMap();
    function internalBinding(name) {
        let binding = bindings.get(name);
        if (binding === undefined) {
            binding = createBinding(name);
            bindings.set(name, binding);
            const script = native.script(`binding/${name}`);
            ObjectAssign(binding, script === undefined ? smallBindings[name]?.(binding) : script(realm, binding));
        }
        return binding;
    }

    const modules = new SafeMap();
    const replace = (id, exports) => modules.set(id, { exports, id, loaded: true });
    const options = { __proto__: null, "--async-context-frame": true, "--stack-trace-limit": 10, "--network-family-autoselection": true };
    replace("internal/bootstrap/realm", { BuiltinModule: { exists: hasSource } });
    replace("internal/options", {
        getOptionValue: name => options[name],
        getEmbedderOptions: () => ({ __proto__: null }),
        getAllowUnauthorized: () => false,
        refreshOptions() {},
    });
    const startupSnapshot = {
        isBuildingSnapshot: () => false,
        addSerializeCallback() {}, addDeserializeCallback() {}, addAfterUserSerializeDeserializeSnapshot() {},
        setDeserializeMainFunction() {},
    };
    replace("internal/v8/startup_snapshot", { ...startupSnapshot, namespace: startupSnapshot });
    // Node reads the text of a failed `assert()` call from V8.
    replace("internal/errors/error_source", { getErrorSourceExpression: native.callExpression, getErrorSourceLocation() {} });
    replace("internal/util/trace_sigint", {
        setTraceSigInt(enable) { throw new primordials.Error("util.setTraceSigInt() is not available in mongo-sh"); },
    });
    // Child processes name these, but only use them to pass sockets around.
    replace("dgram", { Socket: class Socket {} });
    replace("internal/dgram", { kStateSymbol: primordials.Symbol("state symbol") });
    replace("internal/socket_list", { SocketListSend: class {}, SocketListReceive: class {} });

    function requireBuiltin(id) {
        const cached = modules.get(id);
        if (cached !== undefined) return cached.exports;
        const replacement = native.script(`library/${id}`);
        if (replacement !== undefined) {
            replace(id, replacement(realm));
            return requireBuiltin(id);
        }
        const module = { exports: {}, id, loaded: false };
        const run = source(id);
        modules.set(id, module);
        try {
            ReflectApply(run, undefined, [module.exports, requireBuiltin, module, process, internalBinding, primordials]);
            module.loaded = true;
        } finally {
            if (!module.loaded) modules.delete(id);
        }
        if (id === "buffer") native.adoptBuffers(requireBuiltin("internal/buffer").FastBuffer);
        return module.exports;
    }

    // Scripts get the shell's own timers, so all handles are of one kind.
    // Node's files use Node's timers, which wait on the same queue.
    const { timerFunctions } = native;
    const timers = {
        ...timerFunctions,
        get promises() { return requireBuiltin("timers/promises"); },
    };
    const promisify = primordials.SymbolFor("nodejs.util.promisify.custom");
    for (const name of ["setTimeout", "setImmediate"]) {
        ObjectDefineProperty(timerFunctions[name], promisify, {
            __proto__: null, enumerable: true, get: () => requireBuiltin("timers/promises")[name],
        });
    }

    /** What scripts get for a public module. */
    function requirePublic(id) {
        switch (id) {
            case "module": return native.moduleClass();
            case "process": return process;
            case "sys": return requireBuiltin("util");
            case "timers": return timers;
            default: return requireBuiltin(id);
        }
    }
    const isPublic = id => ArrayPrototypeIncludes(publicModules, id);

    return { require: requireBuiltin, requirePublic, internalBinding, isPublic, primordials };
})
