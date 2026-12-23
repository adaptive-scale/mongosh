// The part of `net` that child processes and terminals need: a stream over one
// pipe or terminal. Networking itself is not available.
(function (realm) {
    "use strict";
    const { require, internalBinding } = realm;
    const { FunctionPrototypeCall, ObjectDefineProperty, ObjectSetPrototypeOf, Symbol } = realm.primordials;
    const { ErrnoException } = require("internal/errors");
    const { Duplex } = require("stream");
    const { UV_ECANCELED } = internalBinding("uv");

    const kReading = Symbol("reading");
    const kStopped = Symbol("stopped");

    // A function, because `tty` calls it for objects of its own classes.
    function Socket(options) {
        if (!(this instanceof Socket)) return new Socket(options);
        // A pipe to a child goes one way, and Node says which.
        const { handle, readable = true, writable = options.readable !== true, readableHighWaterMark } = options;
        FunctionPrototypeCall(Duplex, this, { readable, writable, readableHighWaterMark, allowHalfOpen: false });
        this._handle = handle;
        this.bytesRead = 0;
        this.bytesWritten = 0;
    }
    ObjectSetPrototypeOf(Socket.prototype, Duplex.prototype);
    ObjectSetPrototypeOf(Socket, Duplex);

    const methods = {
        _read() {
            const handle = this._handle;
            if (!handle) return;
            this[kReading] = true;
            handle.read((status, chunk) => {
                this[kReading] = false;
                if (status === UV_ECANCELED || this.destroyed) return;
                if (status !== 0) {
                    this.destroy(new ErrnoException(status, "read"));
                } else if (chunk.length === 0) {
                    this.push(null);
                } else {
                    this.bytesRead += chunk.length;
                    this.push(chunk);
                }
            });
        },
        _write(chunk, encoding, callback) {
            const handle = this._handle;
            if (!handle) return;
            handle.write(chunk, status => {
                if (status === UV_ECANCELED) return;
                if (status === 0) this.bytesWritten += chunk.length;
                callback(status === 0 ? null : new ErrnoException(status, "write"));
            });
        },
        _final(callback) {
            this._handle?.close();
            callback();
        },
        _destroy(error, callback) {
            this._handle?.close();
            this._handle = null;
            callback(error);
        },
        // Only a terminal can stop a read, because the shell also reads from it.
        pause() {
            if (this[kReading] && this._handle?.stop) {
                this._handle.stop();
                this[kReading] = false;
                this[kStopped] = true;
            }
            return FunctionPrototypeCall(Duplex.prototype.pause, this);
        },
        resume() {
            if (this[kStopped]) {
                this[kStopped] = false;
                this._read();
            }
            return FunctionPrototypeCall(Duplex.prototype.resume, this);
        },
        ref() { this._handle?.ref(); return this; },
        unref() { this._handle?.unref(); return this; },
    };
    for (const name in methods) {
        ObjectDefineProperty(Socket.prototype, name, {
            __proto__: null, value: methods[name], writable: true, enumerable: true, configurable: true,
        });
    }

    return { Socket, Server: class Server {}, BoundSocket: class BoundSocket {} };
})
