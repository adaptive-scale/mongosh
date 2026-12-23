// The public `crypto` module. Node's own file also loads ciphers, signatures
// and Web Crypto. This one offers the parts that mongo-sh has.
(function (options) {
    "use strict";
    const { require, internalBinding, primordials } = options;
    const { Error, ObjectDefineProperty } = primordials;
    const { codes } = require("internal/errors");
    const { deprecate } = require("internal/util");
    const { Hash, Hmac, hash } = require("internal/crypto/hash");
    const { hkdf, hkdfSync } = require("internal/crypto/hkdf");
    const { pbkdf2, pbkdf2Sync } = require("internal/crypto/pbkdf2");
    const { scrypt, scryptSync } = require("internal/crypto/scrypt");
    const { createSecretKey, KeyObject } = require("internal/crypto/keys");
    const { getHashes } = require("internal/crypto/util");
    const {
        getRandomValues, randomBytes, randomFill, randomFillSync, randomInt, randomUUID,
    } = require("internal/crypto/random");
    const { isArrayBufferView, isAnyArrayBuffer } = require("internal/util/types");

    function timingSafeEqual(left, right) {
        const check = (name, value) => {
            if (isArrayBufferView(value) || isAnyArrayBuffer(value)) return;
            throw new codes.ERR_INVALID_ARG_TYPE(name, ["ArrayBuffer", "Buffer", "TypedArray", "DataView"], value);
        };
        check("buf1", left);
        check("buf2", right);
        const equal = internalBinding("crypto").equal(left, right);
        if (typeof equal !== "boolean") {
            const error = new primordials.RangeError("Input buffers must have the same byte length");
            error.code = "ERR_CRYPTO_TIMING_SAFE_EQUAL_LENGTH";
            throw error;
        }
        return equal;
    }

    const crypto = {
        createHash: (algorithm, options) => new Hash(algorithm, options),
        createHmac: (algorithm, key, options) => new Hmac(algorithm, key, options),
        createSecretKey, getHashes, hash, hkdf, hkdfSync, pbkdf2, pbkdf2Sync, randomBytes, randomFill, randomFillSync,
        randomInt, randomUUID, scrypt, scryptSync, timingSafeEqual,
        getCiphers: () => [],
        getCurves: () => [],
        getFips: () => 0,
        Hash: deprecate(Hash, "crypto.Hash constructor is deprecated.", "DEP0179"),
        Hmac: deprecate(Hmac, "crypto.Hmac constructor is deprecated.", "DEP0181"),
        KeyObject,
        constants: internalBinding("constants").crypto,
        getRandomValues: array => getRandomValues(array),
        // Packages use these two to be independent of the platform.
        webcrypto: { getRandomValues: array => getRandomValues(array), randomUUID },
    };
    for (const name of [
        "checkPrime", "checkPrimeSync", "createCipheriv", "createDecipheriv", "createDiffieHellman",
        "createDiffieHellmanGroup", "createECDH", "createPrivateKey", "createPublicKey", "createSign", "createVerify",
        "diffieHellman", "generateKey", "generateKeyPair", "generateKeyPairSync", "generateKeySync", "generatePrime",
        "generatePrimeSync", "getCipherInfo", "privateDecrypt", "privateEncrypt", "publicDecrypt", "publicEncrypt",
        "sign", "verify",
    ]) {
        const unavailable = () => { throw new Error(`crypto.${name}() is not available in mongo-sh`); };
        crypto[name] = ObjectDefineProperty(unavailable, "name", { __proto__: null, value: name });
    }
    return crypto;
})
