// `internalBinding('tty_wrap')`: a terminal behind `tty.ReadStream` and `tty.WriteStream`.
(function (realm, native) {
    "use strict";
    const { process, internalBinding, require: requireBuiltin } = realm;
    const { isTTY, open, read, stop, setReferenced, setRawMode, windowSize, write } = native;

    class TTY {
        #fd;
        #terminal;
        #operation;
        #referenced = true;
        constructor(fd, context) {
            this.#fd = fd;
            if (isTTY(fd)) return;
            const { UV_EINVAL, getErrorMap } = internalBinding("uv");
            const { 0: code, 1: message } = getErrorMap().get(UV_EINVAL);
            context.errno = UV_EINVAL;
            context.code = code;
            context.message = message;
            context.syscall = "uv_tty_init";
        }
        read(callback) {
            const { FastBuffer } = requireBuiltin("internal/buffer");
            this.#terminal ??= open(this.#fd);
            if (typeof this.#terminal === "number") {
                process.nextTick(callback, this.#terminal);
                this.#terminal = undefined;
                return;
            }
            this.#operation = read(this.#terminal, (status, bytes) => {
                this.#operation = undefined;
                callback(status, bytes && new FastBuffer(bytes.buffer));
            });
            if (!this.#referenced) this.unref();
        }
        /** Leave what the user types next to the others who read it, such as the prompt of the shell. */
        stop() {
            if (this.#operation === undefined) return;
            stop(this.#terminal, this.#operation);
            this.#terminal = this.#operation = undefined;
        }
        // Writes are synchronous, so the output stays in order with that of the shell.
        write(bytes, callback) { callback(write(this.#fd, bytes)); }
        setRawMode(mode) { return setRawMode(this.#fd, mode !== 0); }
        setBlocking() { return 0; }
        getWindowSize(size) {
            const { 0: columns, 1: rows } = windowSize(this.#fd);
            size[0] = columns;
            size[1] = rows;
            return 0;
        }
        close() { this.stop(); }
        #reference(value) {
            this.#referenced = value;
            if (this.#operation !== undefined) setReferenced(this.#operation, value);
        }
        ref() { this.#reference(true); }
        unref() { this.#reference(false); }
    }
    return { TTY, UV_TTY_MODE_NORMAL: 0, UV_TTY_MODE_IO: 2, UV_TTY_MODE_RAW_VT: 3 };
})
