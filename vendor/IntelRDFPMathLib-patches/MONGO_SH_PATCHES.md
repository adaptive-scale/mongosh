# Intel's decimal library

libmongocrypt uses the Decimal Floating-Point Math Library of Intel to encrypt Decimal128
values for range queries. Its release contains an archive with version 2.0 update 2, which
`make vendor` unpacks to `vendor/IntelRDFPMathLib`, with the patch in [series](series).
[mongocrypt-sys](../mongocrypt-sys-patches/MONGO_SH_PATCHES.md) compiles it.

| Patch | Contract | Verification |
| --- | --- | --- |
| Fixes of MongoDB | Compile with current compilers and C libraries. libmongocrypt applies the same changes in its own build, from the `mongo-inteldfp-*.patch` files in its `etc` directory. The one for s390x is left out, because mongo-sh does not support that processor. | A build for each release target, and the Decimal128 snippet of `encryption` |
| Fixes for Windows, in the same patch | `INT_64` has 64 bits: with GCC and Clang it is `long`, which has 32 bits on Windows. `fexcept_t` comes from the C library. | The Windows builds |

## Upgrading

Upgrade it together with libmongocrypt: the series file has the checksum of the archive
in `third-party`, and `cmake/IntelDFP.cmake` lists the patches, the source files and the
settings that `vendor/mongocrypt-sys/build.rs` must use.
