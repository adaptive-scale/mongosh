// The JavaScript parts of the bindings for hashes and compression.
(function (realm) {
    "use strict";
    const { native, require: requireBuiltin } = realm;
    const {
        ArrayBufferIsView, ArrayFrom, ArrayIsArray, ArrayPrototypeMap, Error, RangeError, TypedArrayPrototypeSet,
        Uint8Array,
    } = realm.primordials;
    const shellTimers = native.timerFunctions;

    return {
        crypto({ openHash, openHmac, copyHash, updateHash, finishHash, derive, deriveLater, randomFillSync }) {
            const { FastBuffer } = requireBuiltin("internal/buffer");
            const { codes } = requireBuiltin("internal/errors");
            const { normalizeEncoding } = requireBuiltin("internal/util");
            const { Buffer } = requireBuiltin("buffer");
            const kCryptoJobAsync = 0, kCryptoJobSync = 1;

            function encode(bytes, encoding) {
                const buffer = new FastBuffer(bytes.buffer);
                // Node returns a Buffer for an encoding that it does not know.
                const known = encoding ? normalizeEncoding(encoding) : undefined;
                return known === undefined ? buffer : buffer.toString(known);
            }
            function openKnownHash(algorithm, length) {
                const hasher = openHash(algorithm);
                if (hasher === null || hasher === undefined) throw new Error("Digest method not supported");
                if (length !== undefined && length !== finishHash(hasher).length) throw new Error("Unsupported output length");
                return hasher;
            }
            class Hash {
                #hasher;
                constructor(source, length) {
                    this.#hasher = source instanceof Hash ? copyHash(source.#hasher) : openKnownHash(source, length);
                }
                update(data, encoding) { updateHash(this.#hasher, data, encoding); return true; }
                digest(encoding) { return encode(finishHash(this.#hasher), encoding); }
            }
            class KeyObjectHandle {
                init(type, data) { this.data = Buffer.from(ArrayBufferIsView(data) ? new Uint8Array(data.buffer, data.byteOffset, data.byteLength) : data); }
                export() { return Buffer.from(this.data); }
                getSymmetricKeySize() { return this.data.length; }
                equals(other) { return this.data.equals(other.data); }
            }
            const keyData = key => key instanceof KeyObjectHandle ? key.data : key;
            class Hmac {
                #hasher;
                init(algorithm, key) {
                    this.#hasher = openHmac(algorithm, keyData(key));
                    if (this.#hasher === null || this.#hasher === undefined) throw new codes.ERR_CRYPTO_INVALID_DIGEST(algorithm);
                }
                update(data, encoding) { updateHash(this.#hasher, data, encoding); return true; }
                digest(encoding) { return encode(finishHash(this.#hasher), encoding); }
            }

            function createError(code, details) {
                if (codes[code] !== undefined) return new codes[code](details);
                const text = code === "ERR_CRYPTO_INVALID_SCRYPT_PARAMS" ? "Invalid scrypt params" : "Operation failed";
                const error = new RangeError(text + details);
                error.code = code;
                return error;
            }
            const job = kind => class {
                #mode;
                #arguments;
                constructor(mode, ...args) {
                    this.#mode = mode;
                    this.#arguments = ArrayPrototypeMap(args, keyData);
                }
                run() {
                    const outcome = result => ArrayIsArray(result) ? [createError(result[0], result[1])] : [undefined, result.buffer];
                    if (this.#mode === kCryptoJobSync) return outcome(derive(kind, this.#arguments));
                    deriveLater(kind, this.#arguments, result => {
                        const { 0: error, 1: value } = outcome(result);
                        this.ondone(error, value);
                    });
                }
            };
            class RandomBytesJob {
                #target;
                constructor(mode, buffer, offset, size) { this.#target = [buffer, offset, size]; }
                run() {
                    const { 0: buffer, 1: offset, 2: size } = this.#target;
                    deriveLater("random", [size], bytes => {
                        const view = ArrayBufferIsView(buffer) ? new Uint8Array(buffer.buffer, buffer.byteOffset, buffer.byteLength) : new Uint8Array(buffer);
                        TypedArrayPrototypeSet(view, bytes, offset);
                        this.ondone();
                    });
                }
            }
            class NativeKeyObject {
                #slots;
                constructor(handle) { this.#slots = [0, handle]; }
                static slots = key => key.#slots;
                static is = value => value !== null && typeof value === "object" && #slots in value;
            }
            const { slots, is } = NativeKeyObject;
            return {
                Hash, Hmac, KeyObjectHandle, RandomBytesJob, PBKDF2Job: job("pbkdf2"), ScryptJob: job("scrypt"),
                HKDFJob: job("hkdf"), kCryptoJobAsync, kCryptoJobSync, kCryptoJobWebCrypto: 2,
                kKeyTypeSecret: 0, kKeyTypePublic: 1, kKeyTypePrivate: 2,
                oneShotDigest(algorithm, id, cache, input, encoding, encodingId, length) {
                    const hasher = openKnownHash(algorithm, length);
                    updateHash(hasher, input, "utf8");
                    return encode(finishHash(hasher), encoding);
                },
                randomFillSync,
                secureBuffer: size => new Uint8Array(size),
                createNativeKeyObjectClass: create => create(NativeKeyObject),
                getKeyObjectSlots: slots,
                isKeyObject: is,
                createCryptoKeyClass: create => create(class NativeCryptoKey {}),
                getCryptoKeySlots() {},
                isCryptoKey: () => false,
                getCachedAliases: () => ({}), getCachedMacAliases: () => ({}),
                getFipsCrypto: () => 0, getFipsCryptoGeneration: () => 0,
                getCiphers: () => [], getCurves: () => [], getMacs: () => [], isKeyAlgorithmAvailable: () => false,
            };
        },
        zlib({ openCodec, writeCodec, resetCodec, setLevel }) {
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
                    shellTimers.setImmediate(() => { if (this.#finish(result)) this.#callback(); });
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
        },
    };
})
