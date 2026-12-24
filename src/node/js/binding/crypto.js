// `internalBinding('crypto')`: the classes around the native hashes and key derivation.
(function (realm, native) {
    "use strict";
    const { internalBinding, require: requireBuiltin } = realm;
    const {
        ArrayBufferIsView, ArrayIsArray, ArrayPrototypeMap, Error, RangeError, TypeError, TypedArrayPrototypeSet, Uint8Array,
    } = realm.primordials;
    const { openHash, openHmac, copyHash, updateHash, finishHash, derive, deriveLater, randomFillSync, equal } = native;

    const { FastBuffer } = requireBuiltin("internal/buffer");
    const { codes } = requireBuiltin("internal/errors");
    const { normalizeEncoding } = requireBuiltin("internal/util");
    const { Buffer } = requireBuiltin("buffer");
    const { isAnyArrayBuffer } = internalBinding("types");
    const kCryptoJobAsync = 0, kCryptoJobSync = 1;

    const viewOf = data => ArrayBufferIsView(data) ? new Uint8Array(data.buffer, data.byteOffset, data.byteLength) : new Uint8Array(data);
    function encode(bytes, encoding) {
        const buffer = new FastBuffer(bytes.buffer);
        // Node returns a Buffer for an encoding that it does not know.
        const known = encoding ? normalizeEncoding(encoding) : undefined;
        return known === undefined ? buffer : buffer.toString(known);
    }
    function openKnownHash(algorithm, length, message = "Digest method not supported") {
        const hasher = openHash(algorithm);
        if (hasher === null || hasher === undefined) throw new Error(message);
        if (length !== undefined && length !== finishHash(hasher).length) throw new Error("Unsupported output length");
        return hasher;
    }
    // What hashes with and without a key have in common.
    class Hasher {
        #hasher;
        start(hasher) { this.#hasher = hasher; }
        copy() { return copyHash(this.#hasher); }
        update(data, encoding) { updateHash(this.#hasher, data, encoding); return true; }
        digest(encoding) { return encode(finishHash(this.#hasher), encoding); }
    }
    class Hash extends Hasher {
        constructor(source, length) {
            super();
            this.start(source instanceof Hash ? source.copy() : openKnownHash(source, length));
        }
    }
    class KeyObjectHandle {
        init(type, data) { this.data = Buffer.from(viewOf(data)); }
        export() { return Buffer.from(this.data); }
        exportJwk(target) {
            target.kty = "oct";
            target.k = this.data.toString("base64url");
            return target;
        }
        getSymmetricKeySize() { return this.data.length; }
        equals(other) { return this.data.equals(other.data); }
    }
    const keyData = key => key instanceof KeyObjectHandle ? key.data : key;
    class Hmac extends Hasher {
        init(algorithm, key) {
            const hasher = openHmac(algorithm, keyData(key));
            if (hasher === null || hasher === undefined) throw new codes.ERR_CRYPTO_INVALID_DIGEST(algorithm);
            this.start(hasher);
        }
    }

    const failures = {
        __proto__: null, ERR_CRYPTO_INVALID_SCRYPT_PARAMS: "Invalid scrypt params", ERR_CRYPTO_INVALID_KEYLEN: "Invalid key length",
    };
    function createError(code, details) {
        if (codes[code] !== undefined) return new codes[code](details);
        const error = new RangeError((failures[code] ?? "Operation failed") + details);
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
                TypedArrayPrototypeSet(viewOf(buffer), bytes, offset);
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
    function timingSafeEqual(...buffers) {
        const { 0: left, 1: right } = buffers;
        const check = (name, value) => {
            if (ArrayBufferIsView(value) || isAnyArrayBuffer(value)) return;
            const error = new TypeError(`The "${name}" argument must be an instance of ArrayBuffer, Buffer, TypedArray, or DataView.`);
            error.code = "ERR_INVALID_ARG_TYPE";
            throw error;
        };
        check("buf1", left);
        check("buf2", right);
        const result = equal(left, right);
        if (typeof result !== "boolean") {
            const error = new RangeError("Input buffers must have the same byte length");
            error.code = "ERR_CRYPTO_TIMING_SAFE_EQUAL_LENGTH";
            throw error;
        }
        return result;
    }

    return {
        timingSafeEqual,
        Hash, Hmac, KeyObjectHandle, RandomBytesJob, PBKDF2Job: job("pbkdf2"), ScryptJob: job("scrypt"),
        HKDFJob: job("hkdf"), kCryptoJobAsync, kCryptoJobSync, kCryptoJobWebCrypto: 2,
        kKeyTypeSecret: 0, kKeyTypePublic: 1, kKeyTypePrivate: 2,
        oneShotDigest(algorithm, id, cache, input, encoding, encodingId, length) {
            const hasher = openKnownHash(algorithm, length, `Digest method ${algorithm} is not supported`);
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
})
