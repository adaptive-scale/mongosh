// The part of `net` that Node's child processes need: a stream over one pipe.
// Networking itself is not available.
(function (realm) {
    "use strict";
    const { require, internalBinding } = realm;
    const { Duplex } = require("stream");
    const { ErrnoException } = require("internal/errors");
    const { UV_ECANCELED } = internalBinding("uv");

    class Socket extends Duplex {
        constructor({ handle, readable }) {
            super({ readable, writable: !readable, allowHalfOpen: false });
            this._handle = handle;
            this.bytesRead = 0;
            this.bytesWritten = 0;
        }
        _read() {
            const handle = this._handle;
            if (!handle) return;
            handle.read((status, chunk) => {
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
        }
        _write(chunk, encoding, callback) {
            const handle = this._handle;
            if (!handle) return;
            handle.write(chunk, status => {
                if (status === UV_ECANCELED) return;
                if (status === 0) this.bytesWritten += chunk.length;
                callback(status === 0 ? null : new ErrnoException(status, "write"));
            });
        }
        _final(callback) {
            this._handle?.close();
            callback();
        }
        _destroy(error, callback) {
            this._handle?.close();
            this._handle = null;
            callback(error);
        }
        ref() { this._handle?.ref(); return this; }
        unref() { this._handle?.unref(); return this; }
    }

    return {
        Socket: function (options) { return new Socket(options); },
        Server: class Server {},
        BoundSocket: class BoundSocket {},
    };
})
