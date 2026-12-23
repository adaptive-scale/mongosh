// `internalBinding('fs')`: the three forms of each native operation, chosen by
// the argument in the place of the callback.
(function (realm, native) {
    "use strict";
    const { unavailable, perIsolateSymbols, script, require: requireBuiltin } = realm;
    const {
        ArrayPrototypeIncludes, BigInt64Array, Float64Array, Promise, PromisePrototypeThen,
    } = realm.primordials;
    const { operations, run, submit } = native;
    const { fs_use_promises_symbol: kUsePromises } = perIsolateSymbols;

    // Node checks the descriptor of these in native code.
    const descriptorOperations = ["close", "fsync", "fdatasync", "fstat", "ftruncate", "fchmod", "fchown", "futimes"];
    // Callers of these read the error from an object that they pass last.
    const contextOperations = ["writeBuffer", "writeString"];

    function runNow(operation, args, context) {
        const { error, value } = run(operation, args);
        if (error === undefined) return value;
        if (context === undefined) throw error;
        context.errno = error.errno;
        context.code = error.code;
        context.syscall = error.syscall;
        return undefined;
    }

    function define(operation, name, position) {
        const takesDescriptor = ArrayPrototypeIncludes(descriptorOperations, name);
        const takesContext = ArrayPrototypeIncludes(contextOperations, name);
        return (...args) => {
            if (takesDescriptor) requireBuiltin("internal/fs/utils").getValidatedFd(args[0]);
            const request = args[position];
            if (request === undefined) return runNow(operation, args, takesContext ? args[position + 1] : undefined);
            args[position] = undefined;
            if (request === kUsePromises) {
                return new Promise((resolve, reject) => {
                    submit(operation, args, (error, value) => error === null ? resolve(value) : reject(error));
                });
            }
            submit(operation, args, (error, value) => {
                if (value === undefined) request.oncomplete(error);
                else request.oncomplete(error, value);
            });
        };
    }

    const binding = { kUsePromises, kFsStatsFieldsNumber: 18 };
    for (let index = 0; index < operations.length; index++) {
        const { 0: name, 1: position } = operations[index];
        binding[name] = define(index, name, position);
    }

    class FSReqCallback {
        constructor(bigint) { this.bigint = bigint; }
    }
    class FileHandle {
        constructor(fd) { this.fd = fd; }
        getAsyncId() { return 0; }
        close() {
            const fd = this.fd;
            this.fd = -1;
            return binding.close(fd, kUsePromises);
        }
        releaseFD() {
            const fd = this.fd;
            this.fd = -1;
            return fd;
        }
    }

    const openFileHandle = (path, flags, mode, request) =>
        PromisePrototypeThen(binding.open(path, flags, mode, request), fd => new FileHandle(fd));
    return {
        ...binding, ...script("copy")(realm, binding), openFileHandle, FSReqCallback, FileHandle,
        StatWatcher: unavailable("fs.watchFile()"), statValues: new Float64Array(36), bigintStatValues: new BigInt64Array(36),
    };
})
