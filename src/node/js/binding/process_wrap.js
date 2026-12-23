// `internalBinding('process_wrap')`: child processes.
(function (realm, native) {
    "use strict";
    const { process, internalBinding } = realm;
    const { ArrayPrototypeMap, Error, ObjectKeys } = realm.primordials;
    const { spawn, spawnSync, kill, setReferenced, read, write, close } = native;

    /** What the native code needs to know about the streams of a child. */
    function streamsOf(stdio) {
        return ArrayPrototypeMap(stdio, ({ type, fd }, index) => {
            if (type === "wrap" || (index > 2 && type !== "ignore")) {
                throw new Error("mongo-sh gives a child process only its three standard streams: 'pipe', 'ignore', 'inherit' or a file descriptor");
            }
            return type === "overlapped" ? "pipe" : type === "inherit" || type === "fd" ? fd ?? index : type;
        });
    }

    const signals = { __proto__: null };
    const { signals: numbers } = internalBinding("constants").os;
    for (const name in numbers) signals[numbers[name]] ??= name;
    const signalName = number => signals[number] ?? null;
    const constants = { kProcessFlagDetached: 1, kProcessFlagWindowsHide: 2, kProcessFlagWindowsVerbatimArguments: 4 };
    class Process {
        #running;
        spawn(file, args, cwd, envPairs, stdio, flags, uid, gid) {
            const options = {
                file, args, cwd, envPairs, uid, gid, streams: streamsOf(stdio), detached: (flags & 1) !== 0,
                windowsHide: (flags & 2) !== 0, windowsVerbatimArguments: (flags & 4) !== 0,
            };
            const running = spawn(options, (code, signal) => this.onexit(code, signalName(signal) ?? ""));
            if (typeof running === "number") return running;
            this.#running = running;
            this.pid = running.pid;
            for (let index = 0; index < 3; index++) stdio[index].handle?.attach(running.pipes[index]);
            return 0;
        }
        kill(signal) { return this.#running ? kill(this.#running.process, signal) : internalBinding("uv").UV_ESRCH; }
        close() {}
        ref() { if (this.#running) setReferenced(this.#running.operation, true); }
        unref() { if (this.#running) setReferenced(this.#running.operation, false); }
        hasRef() { return this.#running !== undefined; }
    }
    // Changes to `process.env` reach the child.
    const getEnvPairs = () => ArrayPrototypeMap(ObjectKeys(process.env), name => `${name}=${process.env[name]}`);
    /** Run a child to its end. Its output is in `output` and `errors`. */
    function runToEnd(options) {
        const result = spawnSync({ ...options, streams: streamsOf(options.stdio) });
        return { ...result, signal: signalName(result.signal) };
    }
    return { Process, constants, getEnvPairs, runToEnd, setReferenced, read, write, close };
})
