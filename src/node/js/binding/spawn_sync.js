// `internalBinding('spawn_sync')`: child processes that the script waits for.
(function (realm) {
    "use strict";
    const { internalBinding, require: requireBuiltin } = realm;
    const { ArrayPrototypeMap } = realm.primordials;

    const { runToEnd } = internalBinding("process_wrap");
    const { FastBuffer } = requireBuiltin("internal/buffer");

    return {
        spawn(options) {
            const { stdio } = options;
            const { pid = 0, status = null, signal, error, output, errors } = runToEnd({
                ...options, input: stdio[0].input ?? undefined, detached: Boolean(options.detached),
                windowsHide: Boolean(options.windowsHide), windowsVerbatimArguments: Boolean(options.windowsVerbatimArguments),
            });
            const result = { pid, output: null, status, signal };
            if (pid !== 0) {
                const piped = (index, bytes) => stdio[index].type === "pipe" ? new FastBuffer(bytes.buffer) : null;
                result.output = ArrayPrototypeMap(stdio, () => null);
                result.output[1] = piped(1, output);
                result.output[2] = piped(2, errors);
            }
            if (error !== undefined && error !== null) result.error = error;
            return result;
        },
    };
})
