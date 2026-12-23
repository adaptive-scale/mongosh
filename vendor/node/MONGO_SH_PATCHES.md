# mongo-sh patches to the Node.js library

`lib` has the files of Node.js 24.24.0 that mongo-sh uses. This is the version that
mongosh 2.14.4 includes. `build.rs` compiles every file to bytecode, which the shell
embeds. All files are as Node.js published them, except for the two in this table. The
reproducible patch series is in [node-patches](../node-patches/series), and
`make vendor-check` verifies it against the published release. The licence is in
[LICENSE](LICENSE).

| Patch | Contract | Verification |
| --- | --- | --- |
| Crypto without ciphers and keys, `lib/crypto.js` | Load hashes, HMAC, key derivation, secret keys and random values only. Every other function and class of the module still exists, and throws an error that names it when it is called. `crypto.webcrypto` has only `getRandomValues()` and `randomUUID()`. | `node_crypto_zlib`, `node_surface`, and the crypto snippets of `node_missing` |
| One realm, `lib/internal/util.js` | Take the `RegExp` that scripts cannot change from the primordials. Node.js creates a second realm for it with `vm`, which mongo-sh does not have. | `node_path_url` (`url.fileURLToPath()` with `windows: true`) |

## Changes outside these files

The files reach the system through `internalBinding`. Node.js has it in C++. Here the
native half is in `src/node/binding`, and the JavaScript half in `src/node/js/binding`
and `src/node/js/bindings.js`.

Some library files are not included, because what they do is not available or works
differently in the shell. These take their place:

| Node.js file | Replacement |
| --- | --- |
| `net` | `src/node/js/library/net.js`: a stream over a pipe to a child process. Scripts cannot load it. |
| `module` and the CommonJS loader | `src/node/js/loader.js`, which resolves names in Rust |
| The ES module loader | `src/node/js/esm.js`, on the module loader of QuickJS |
| `process` and `internal/bootstrap/node` | `src/node/js/process.js` |
| `timers` | The shell's own timers, so that all handles are of one kind |
| `dgram`, `internal/dgram`, `internal/socket_list`, `internal/options`, `internal/bootstrap/realm`, `internal/errors/error_source`, `internal/util/trace_sigint`, `internal/v8/startup_snapshot` | A few lines each in `src/node/js/bootstrap.js` |

A public module that is not in `PUBLIC_MODULES` in `src/node/mod.rs` throws an error that
names it.

## Upgrading Node.js

1. Extract the source release of the new version from <https://nodejs.org/dist/>.
2. Run `python3 scripts/vendor-patches.py node` to verify that the current patch series
   reconstructs the vendored files.
3. Try the series on the new version with
   `python3 scripts/vendor-patches.py node --upstream /path/to/node-vNEW --apply /tmp/node-NEW-patched`.
   Inspect conflicts against the contracts above.
4. Replace `lib` and `LICENSE` with the result. Change `NODE_VERSION` in
   `src/node/process.rs`, and the version and checksum in the series file. Regenerate the
   series with `--refresh` and run the command from step 2 again.
5. Run `cargo test node::` and the `node_*` parity cases. A file that needs another
   library file or a new native function fails with an error that names it.
