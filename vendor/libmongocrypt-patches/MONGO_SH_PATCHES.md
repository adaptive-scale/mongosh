# mongo-sh patches to libmongocrypt

The sources of libmongocrypt 1.18.2 and its kms-message library, as MongoDB published them,
with the patches in [series](series). `make vendor` writes the result to
`vendor/libmongocrypt`, and [mongocrypt-sys](../mongocrypt-sys-patches/MONGO_SH_PATCHES.md)
compiles it.

| Patch | Contract | Verification |
| --- | --- | --- |
| Context of the CTR hooks, `src/mongocrypt.c`, `src/mongocrypt-crypto.c` | Call the hooks of `mongocrypt_setopt_aes_256_ctr` with the context given there. libmongocrypt ignores it and passes the context of the other cryptography hooks. The Rust bindings have a context for each, so they would call the wrong function, which crashes or encrypts with the wrong cipher. | The `encryption` and `enterprise_encryption` checks |
