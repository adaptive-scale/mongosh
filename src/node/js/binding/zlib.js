// `internalBinding('zlib')`: the handle classes around the native streams.
(function (realm, native) {
    "use strict";
    const { timerFunctions, require: requireBuiltin } = realm;
    const { ArrayFrom } = realm.primordials;
    const { openCodec, writeCodec, resetCodec, setLevel } = native;

    class Handle {
        #codec;
        #state;
        #callback;
        #mode;
        constructor(mode) { this.#mode = mode; }
        open(options, state, callback) {
            this.#codec = openCodec({ mode: this.#mode, ...options });
            if (this.#codec.code !== undefined) {
                const { ERR_ZLIB_INITIALIZATION_FAILED } = requireBuiltin("internal/errors").codes;
                throw new ERR_ZLIB_INITIALIZATION_FAILED();
            }
            this.#state = state;
            this.#callback = callback;
        }
        #finish(result) {
            if (result.code !== undefined) {
                this.onerror(result.message, result.errno, result.code);
                return false;
            }
            this.#state[0] = result[0];
            this.#state[1] = result[1];
            return true;
        }
        #step(flush, input, inputOffset, inputLength, output, outputOffset, outputLength) {
            return writeCodec(this.#codec, flush, [input, inputOffset, inputLength], [output, outputOffset, outputLength]);
        }
        writeSync(...args) { this.#finish(this.#step(...args)); }
        // Each step fills at most one chunk, so it runs right away.
        // Only the callback waits for the next turn.
        write(...args) {
            const result = this.#step(...args);
            timerFunctions.setImmediate(() => { if (this.#finish(result)) this.#callback(); });
        }
        reset() { resetCodec(this.#codec); }
        params(level) { setLevel(this.#codec, level); }
        close() {}
    }
    class Zlib extends Handle {
        init(windowBits, level, memoryLevel, strategy, state, callback, dictionary, oneMember) {
            this.open({ windowBits, level, dictionary, oneMember }, state, callback);
        }
    }
    class BrotliEncoder extends Handle {
        init(parameters, state, callback, dictionary) {
            this.open({ parameters: ArrayFrom(parameters), dictionary }, state, callback);
        }
    }
    class BrotliDecoder extends BrotliEncoder {}
    class ZstdCompress extends Handle {
        constructor() { super(10); }
        init(parameters, sourceSize, state, callback, dictionary, oneMember) {
            this.open({ parameters: ArrayFrom(parameters), sourceSize, dictionary, oneMember }, state, callback);
        }
    }
    class ZstdDecompress extends Handle {
        constructor() { super(11); }
        init(...args) { ZstdCompress.prototype.init.apply(this, args); }
    }
    return { Zlib, BrotliEncoder, BrotliDecoder, ZstdCompress, ZstdDecompress };
})
