// The JavaScript parts of the bindings for child processes. Each entry gets the
// native functions of its binding.
(function (realm) {
    "use strict";
    const { process, internalBinding, require: requireBuiltin } = realm;
    const {
        ArrayPrototypeMap, Error, Int32Array, ObjectKeys, SafeSet,
    } = realm.primordials;

    /** What the native code needs to know about the streams of a child. */
    function streamsOf(stdio) {
        return ArrayPrototypeMap(stdio, ({ type, fd }, index) => {
            if (type === "wrap" || (index > 2 && type !== "ignore")) {
                throw new Error("mongo-sh gives a child process only its three standard streams: 'pipe', 'ignore', 'inherit' or a file descriptor");
            }
            return type === "overlapped" ? "pipe" : type === "inherit" || type === "fd" ? fd ?? index : type;
        });
    }

    return {
        pipe_wrap: () => ({
            // Our end of a pipe to a child. Starting the child fills it in.
            Pipe: class Pipe {
                #pipe;
                #operations = new SafeSet();
                #referenced = true;
                constructor(kind) {
                    if (kind === 2) throw new Error("IPC channels to child processes are not available in mongo-sh");
                }
                attach(pipe) { this.#pipe = pipe; }
                #start(run, callback) {
                    const id = run((...results) => {
                        this.#operations.delete(id);
                        callback(...results);
                    });
                    this.#operations.add(id);
                    if (!this.#referenced) internalBinding("process_wrap").setReferenced(id, false);
                }
                read(callback) {
                    const { FastBuffer } = requireBuiltin("internal/buffer");
                    if (!this.#pipe) return process.nextTick(callback, 0, new FastBuffer());
                    this.#start(done => internalBinding("process_wrap").read(this.#pipe, done), (status, bytes) =>
                        callback(status, bytes && new FastBuffer(bytes.buffer)));
                }
                write(bytes, callback) {
                    if (this.#pipe) this.#start(done => internalBinding("process_wrap").write(this.#pipe, bytes, done), callback);
                }
                close() {
                    if (this.#pipe) internalBinding("process_wrap").close(this.#pipe);
                    this.#pipe = undefined;
                }
                #reference(value) {
                    this.#referenced = value;
                    for (const id of this.#operations) internalBinding("process_wrap").setReferenced(id, value);
                }
                ref() { this.#reference(true); }
                unref() { this.#reference(false); }
            },
            constants: { SOCKET: 0, SERVER: 1, IPC: 2, UV_READABLE: 1, UV_WRITABLE: 2 },
        }),
        process_wrap({ spawn, spawnSync, kill, setReferenced, read, write, close }) {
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
            return { Process, constants, getEnvPairs, spawnSync, signalName, setReferenced, read, write, close };
        },
        spawn_sync: () => ({
            spawn(options) {
                const { stdio, detached, windowsHide, windowsVerbatimArguments } = options;
                const { spawnSync, signalName } = internalBinding("process_wrap");
                const { FastBuffer } = requireBuiltin("internal/buffer");
                const result = spawnSync({
                    ...options, streams: streamsOf(stdio), input: stdio[0].input ?? undefined,
                    detached: Boolean(detached), windowsHide: Boolean(windowsHide),
                    windowsVerbatimArguments: Boolean(windowsVerbatimArguments),
                });
                const { pid = 0, status = null, signal, error, output, errors } = result;
                const finished = { pid, output: null, status, signal: signalName(signal) };
                if (pid !== 0) {
                    const piped = (index, bytes) => stdio[index].type === "pipe" ? new FastBuffer(bytes.buffer) : null;
                    finished.output = ArrayPrototypeMap(stdio, () => null);
                    finished.output[1] = piped(1, output);
                    finished.output[2] = piped(2, errors);
                }
                if (error !== undefined && error !== null) finished.error = error;
                return finished;
            },
        }),
        stream_wrap: () => ({
            WriteWrap: class WriteWrap {}, streamBaseState: new Int32Array(5),
            kReadBytesOrError: 0, kArrayBufferOffset: 1, kBytesWritten: 2, kLastWriteWasAsync: 3, kLastWriteErr: 4,
        }),
        tcp_wrap: () => ({ TCP: class TCP {} }),
        tty_wrap: () => ({ TTY: class TTY {} }),
        udp_wrap: () => ({ UDP: class UDP {} }),
    };
})
