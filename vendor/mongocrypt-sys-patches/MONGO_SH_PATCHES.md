# mongo-sh patches to mongocrypt-sys

mongocrypt-sys 0.1.6 has the Rust bindings to libmongocrypt 1.18.2, the library for
client-side field level encryption. The published crate links to a libmongocrypt that is
already installed. `make vendor` applies the patches in [series](series) and writes the
result to `vendor/mongocrypt-sys`.

| Patch | Contract | Verification |
| --- | --- | --- |
| Build from source, `build.rs`, `Cargo.toml` | Compile libmongocrypt, kms-message and libbson from `vendor/libmongocrypt` and `vendor/mongo-c-driver` with the C compiler of the Rust target, and link them statically. CMake and OpenSSL are not needed. | A build for each release target, and the `encryption` checks |

The build replaces CMake's, with these choices:

- libmongocrypt is built without cryptography of its own. The [driver patch](../mongodb-patches/MONGO_SH_PATCHES.md)
  supplies it.
- Decimal128 values cannot be encrypted for range queries. That needs Intel's decimal
  library, which libmongocrypt downloads during its build.
- Only little-endian targets are supported.

## Upgrading

mongocrypt-sys names the libmongocrypt version that it belongs to after the `+`. Upgrade
these together:

1. Change the versions and checksums in the series files of `mongocrypt-sys`,
   [`libmongocrypt`](../libmongocrypt-patches) and [`mongo-c-driver`](../mongo-c-driver-patches).
   `cmake/FetchMongoC.cmake` of libmongocrypt names the `mongo-c-driver` version that it
   is built with.
2. Change `LIBBSON_VERSION` in `vendor/mongocrypt-sys/build.rs`.
3. Compare the settings in `build.rs` with the `CMakeLists.txt` and `*.h.in` files of both
   libraries, and run `python3 scripts/vendor.py mongocrypt-sys --refresh`.
4. Build every release target.
