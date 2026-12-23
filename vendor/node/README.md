# Node.js library files

These files are copied from the `lib` directory of Node.js v24.24.0, the version that
mongosh 2.14.4 includes. They are **not modified**. `build.rs` compiles every file in `lib` to
bytecode, which the shell embeds. Their licence is in [LICENSE](LICENSE).

The files reach the system through `internalBinding`, which `src/node/binding` implements in
Rust. The few files that mongo-sh replaces, such as `net`, are not copied. The replacements
are in `src/node/js`.

## Updating

1. Copy the same files from the `lib` directory of the new version.
2. Change the version in `src/node/process.rs` and in this file, and replace `LICENSE`.
3. Run `cargo test node::` and the `node_*` parity cases. A file that needs another builtin
   file or a new native function fails with an error that names it.
