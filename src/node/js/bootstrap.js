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
    const { ArrayPrototypeIncludes, ObjectDefineProperty, ReflectApply, SafeMap } = primordials;

    /** A class for something that Node has and mongo-sh does not. */
    const unavailable = name => class {
        constructor() { throw new primordials.Error(`${name} is not available in mongo-sh`); }
    };
    const parts = {
        unavailable, native, process, primordials, privateSymbols, perIsolateSymbols, perContext, internalBinding,
        require: requireBuiltin,
    };
    const additions = native.script("bindings")(parts);
    // The larger bindings have scripts of their own.
    const separate = {
        __proto__: null, fs: "files", fs_dir: "files", fs_event_wrap: "files", crypto: "codecs", zlib: "codecs",
        pipe_wrap: "processes", process_wrap: "processes", spawn_sync: "processes", stream_wrap: "processes",
        tcp_wrap: "processes", tty_wrap: "processes", udp_wrap: "processes",
    };

    const bindings = new SafeMap();
    function internalBinding(name) {
        let binding = bindings.get(name);
        if (binding === undefined) {
            binding = createBinding(name);
            bindings.set(name, binding);
            if (additions[name] === undefined && separate[name] !== undefined) {
                primordials.ObjectAssign(additions, native.script(separate[name])(parts));
            }
            const add = additions[name];
            if (add !== undefined) primordials.ObjectAssign(binding, add(binding));
        }
        return binding;
    }

    const isPublic = id => ArrayPrototypeIncludes(publicModules, id);
    const options = { __proto__: null, "--stack-trace-limit": 10, "--network-family-autoselection": true };
    const modules = new SafeMap();
    const replace = (id, exports) => modules.set(id, { exports, id, loaded: true });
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
    // Node reads the text of a failed `assert()` call from V8.
    replace("internal/errors/error_source", { getErrorSourceExpression: native.callExpression, getErrorSourceLocation() {} });
    replace("internal/util/trace_sigint", {
        setTraceSigInt() { throw new primordials.Error("util.setTraceSigInt() is not available in mongo-sh"); },
    });
    // Child processes name these, but only use them to pass sockets around.
    replace("dgram", { Socket: class Socket {} });
    replace("internal/dgram", { kStateSymbol: primordials.Symbol("state symbol") });
    replace("internal/socket_list", { SocketListSend: class {}, SocketListReceive: class {} });
    replace("internal/v8/startup_snapshot", { ...startupSnapshot, namespace: startupSnapshot });

    function requireBuiltin(id) {
        const cached = modules.get(id);
        if (cached !== undefined) return cached.exports;
        if (id === "net") {
            replace(id, native.script("net")({ require: requireBuiltin, internalBinding }));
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
    const realm = { require: requireBuiltin, internalBinding, primordials };
    // Terminal streams other than those of `process` are not available.
    const createTty = () => {
        const { isTTY } = internalBinding("tty_wrap");
        return {
            isatty: fd => primordials.NumberIsInteger(fd) && fd >= 0 && fd <= 2147483647 && isTTY(fd),
            ReadStream: unavailable("tty.ReadStream"),
            WriteStream: unavailable("tty.WriteStream"),
        };
    };
    let crypto, tty;
    function requirePublic(id) {
        if (id === "timers") return timers;
        if (id === "crypto") return crypto ??= native.script("crypto")(realm);
        if (id === "tty") return tty ??= createTty();
        return requireBuiltin(id === "sys" ? "util" : id);
    }

    return { require: requireBuiltin, requirePublic, internalBinding, isPublic, primordials };
})
