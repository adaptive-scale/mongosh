# mongo-sh patches to QuickJS

The shell builds against the published `rquickjs-sys` 0.15.0 crate, which contains the
QuickJS engine, with the patch in [series](series). `make vendor` writes the result to
`vendor/rquickjs-sys`, where the `[patch.crates-io]` entry in the top-level `Cargo.toml`
finds it.

| Patch | Contract | Verification |
| --- | --- | --- |
| Continuation data | Keep one value per runtime that follows asynchronous code. A promise reaction, including the rest of a function after `await`, and every other job run with the value from when they were created. `JS_GetContinuationData()` and `JS_SetContinuationData()` read and replace the current value. Nothing changes for code that does not call them. | `node_async_hooks` |

Node.js gets the same from V8, whose functions have the same purpose, and builds
`AsyncLocalStorage` on them. The promise hook that QuickJS already has cannot replace
this: it does not report when the reaction of a promise starts and ends.

`src/js/continuation.rs` has the safe interface. The scheduler carries the value to the
callbacks that the engine does not know about: timers, `process.nextTick()` and finished
background work.

## Upgrading the engine

1. Change the version and checksum in the series file, and the version of `rquickjs` in
   `Cargo.toml`.
2. Run `python3 scripts/vendor.py rquickjs-sys --reject`, resolve the `.rej` files in
   `vendor/rquickjs-sys` against the contract above, and run
   `python3 scripts/vendor.py rquickjs-sys --refresh`. Every place that creates a job or
   a promise reaction must store the value.
3. Run the `node_async_hooks` parity case.
