// `internalBinding('pipe_wrap')`: our ends of the pipes to a child.
(function (realm) {
    "use strict";
    const { process, internalBinding, require: requireBuiltin } = realm;
    const { Error, SafeSet } = realm.primordials;

    const { setReferenced, read, write, close } = internalBinding("process_wrap");

    return {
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
                if (!this.#referenced) setReferenced(id, false);
            }
            read(callback) {
                const { FastBuffer } = requireBuiltin("internal/buffer");
                if (!this.#pipe) return process.nextTick(callback, 0, new FastBuffer());
                this.#start(done => read(this.#pipe, done), (status, bytes) =>
                    callback(status, bytes && new FastBuffer(bytes.buffer)));
            }
            write(bytes, callback) {
                if (this.#pipe) this.#start(done => write(this.#pipe, bytes, done), callback);
            }
            close() {
                if (this.#pipe) close(this.#pipe);
                this.#pipe = undefined;
            }
            #reference(value) {
                this.#referenced = value;
                for (const id of this.#operations) setReferenced(id, value);
            }
            ref() { this.#reference(true); }
            unref() { this.#reference(false); }
        },
        constants: { SOCKET: 0, SERVER: 1, IPC: 2, UV_READABLE: 1, UV_WRITABLE: 2 },
    };
})
