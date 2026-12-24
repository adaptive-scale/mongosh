// Completes the shell's small `process` object. This follows Node's
// `internal/bootstrap/node`, which sets up the same properties at startup.
(function (native, process, node) {
    "use strict";
    const { require, internalBinding, primordials } = node;
    const {
        Error, FunctionPrototypeCall, Number, NumberIsNaN, ObjectAssign, ObjectDefineProperty,
        ObjectFreeze, ObjectGetOwnPropertyDescriptor, ObjectSetPrototypeOf, Proxy, ReflectDefineProperty, String, SymbolToStringTag, TypeError,
    } = primordials;
    const EventEmitter = require("events");
    const { codes } = require("internal/errors");
    const { parseFileMode, validateInteger, validateString } = require("internal/validators");
    const { emitWarning } = require("internal/process/warning");
    const { wrapProcessMethods, hrtime, hrtimeBigInt, ref, unref } = require("internal/process/per_thread");
    const methods = internalBinding("process_methods");

    // The chain that Node uses: process -> an object named "process" -> EventEmitter.
    const prototype = { __proto__: EventEmitter.prototype };
    const constructor = ObjectDefineProperty(function () {}, "name", { __proto__: null, value: "process" });
    ObjectDefineProperty(prototype, "constructor", { __proto__: null, value: constructor, writable: true, configurable: true });
    constructor.prototype = prototype;
    ObjectSetPrototypeOf(process, prototype);
    ObjectDefineProperty(process, SymbolToStringTag, { __proto__: null, value: "process", configurable: true });
    FunctionPrototypeCall(EventEmitter, process);

    // Variables are strings. Changes reach child processes, not the shell itself.
    const env = new Proxy(process.env, {
        __proto__: null,
        set(target, key, value) {
            if (typeof key === "symbol" || typeof value === "symbol") throw new TypeError("Cannot convert a Symbol value to a string");
            target[key] = String(value);
            return true;
        },
        defineProperty(target, key, descriptor) {
            if (!("value" in descriptor)) {
                throw new codes.ERR_INVALID_OBJECT_DEFINE_PROPERTY("'process.env' does not accept an accessor(getter/setter) descriptor");
            }
            return ReflectDefineProperty(target, key, {
                __proto__: null, value: String(descriptor.value), writable: true, enumerable: true, configurable: true,
            });
        },
    });

    const loaded = { __proto__: null };
    const lazy = (name, create) => ObjectDefineProperty(process, name, {
        __proto__: null, enumerable: true, configurable: true, get: () => loaded[name] ??= create(),
    });
    /** These streams stay open, because the shell keeps using their descriptors. */
    function keepOpen(stream, fd, type) {
        stream.fd = fd;
        stream._type = type;
        stream.destroySoon = stream.destroy;
        stream._destroy = (error, callback) => callback(error);
        return stream;
    }
    function output(fd) {
        if (native.isTerminal(fd)) {
            const { WriteStream } = require("tty");
            const stream = new WriteStream(fd);
            const size = index => ({ __proto__: null, enumerable: true, configurable: true, get: () => native.terminalSize(fd)[index] });
            ObjectDefineProperty(stream, "columns", size(0));
            ObjectDefineProperty(stream, "rows", size(1));
            return keepOpen(stream, fd, "tty");
        }
        const { Writable } = require("stream");
        const stream = new Writable({
            decodeStrings: false,
            write(chunk, encoding, callback) {
                native.write(fd, typeof chunk === "string" ? require("buffer").Buffer.from(chunk, encoding) : chunk);
                callback();
            },
        });
        return keepOpen(stream, fd, "fs");
    }
    lazy("stdout", () => output(1));
    lazy("stderr", () => output(2));
    lazy("stdin", () => {
        if (native.isTerminal(0)) return keepOpen(new (require("tty").ReadStream)(0), 0, "tty");
        const { ReadStream } = require("fs");
        return new ReadStream(null, { fd: 0, autoClose: false });
    });

    // The shell keeps the exit code. Node's rules decide what it can be.
    const { get: getExitCode, set: setExitCode } = ObjectGetOwnPropertyDescriptor(process, "exitCode");
    ObjectDefineProperty(process, "exitCode", {
        __proto__: null, enumerable: true, configurable: true, get: getExitCode,
        set(code) {
            if (code !== null && code !== undefined) {
                const number = typeof code === "string" && code !== "" ? Number(code) : code;
                validateInteger(NumberIsNaN(number) ? code : number, "code");
            }
            FunctionPrototypeCall(setExitCode, process, code);
        },
    });

    hrtime.bigint = hrtimeBigInt;
    const { exit, kill, cpuUsage, resourceUsage, memoryUsage, loadEnvFile } = wrapProcessMethods(methods);
    ObjectAssign(process, {
        title: "mongosh",
        env,
        argv0: process.argv[0],
        execArgv: [],
        domain: null,
        _exiting: false,
        config: ObjectFreeze({ __proto__: null, target_defaults: ObjectFreeze({}), variables: ObjectFreeze({}) }),
        features: ObjectFreeze({
            inspector: false, debug: false, uv: true, ipv6: true, tls_alpn: true, tls_sni: true, tls_ocsp: true, tls: true,
            openssl_is_boringssl: false, cached_builtins: true, require_module: true, quic: false, typescript: false,
        }),
        exit, kill, cpuUsage, resourceUsage, memoryUsage, hrtime, loadEnvFile, ref, unref,
        emitWarning: (warning, ...details) => emitWarning(warning, ...details),
        reallyExit: (...args) => methods.reallyExit(...args),
        _kill: (...args) => methods._kill(...args),
        availableMemory: () => methods.availableMemory(),
        constrainedMemory: () => methods.constrainedMemory(),
        abort: methods.abort,
        uptime: methods.uptime,
        cwd: methods.cwd,
        chdir(directory) {
            validateString(directory, "directory");
            methods.chdir(directory);
        },
        umask: mask => methods.umask(mask === undefined ? undefined : parseFileMode(mask, "mask")),
        getBuiltinModule(id) {
            validateString(id, "id");
            return native.builtin(id);
        },
        binding(name) { throw new Error(`No such module: ${name}`); },
        getActiveResourcesInfo: () => [],
        // mongosh loads the `domain` module, which rules this out.
        setUncaughtExceptionCaptureCallback(callback) {
            throw new codes.ERR_DOMAIN_CANNOT_SET_UNCAUGHT_EXCEPTION_CAPTURE();
        },
        hasUncaughtExceptionCaptureCallback: () => false,
        setSourceMapsEnabled(enabled) {},
    });
    const credentials = internalBinding("credentials");
    if (credentials.implementsPosixCredentials) {
        for (const name of ["getuid", "geteuid", "getgid", "getegid", "getgroups"]) process[name] = credentials[name];
    }

    require("internal/util/debuglog").initializeDebugEnv(process.env.NODE_DEBUG);

    /** Run the `exit` listeners, unless `process.exit()` already did. */
    return function emitExit(code) {
        if (process._exiting) return;
        process._exiting = true;
        process.emit("exit", code);
    };
})
