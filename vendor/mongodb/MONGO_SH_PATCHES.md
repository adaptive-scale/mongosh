# mongo-sh patches to the MongoDB Rust driver

The shell builds against the published `mongodb` 3.9.1 crate through the
`[patch.crates-io]` entry in the top-level `Cargo.toml`. The reproducible
patch series is in [mongodb-patches](../mongodb-patches/series).

| Patch | Contract | Verification |
| --- | --- | --- |
| Handshake metadata limit | Truncate the BSON `client` subdocument at 512 bytes. Speculative authentication and the other handshake fields are outside that budget. This is a standalone candidate for upstream. | Capture the initial authenticated `hello` with long client metadata. |
| Raw commands and cursor close | Opt eligible shell operations into driver retries, attach the retryable-write error label, retry a write whose reply carries a retryable write concern error, and dispatch empty raw commands with the session field first. Await an explicit cursor close on its original server and session. | `tests/test_concerns.sh`, `failpoint/retry_writes`, `tests/test_cursor_advanced.sh`, `failpoint/retry_reads`, `aggregation_wire`, and `tests/parity/wire_trials.py`. |
| Application transport options | Pass the shell's library-backed TLS configuration to rustls and apply `socketTimeoutMS` to stalled application I/O. Monitor and pool handshakes use their own timeouts. | `tests/tls/run.sh` and the socket timeout case in `cli_socket_timeout`. |
| Topology recovery | Recheck a server promptly after a state-change error, including a shutdown reply that clears its pool. Preserve the command error if reselection times out. Keep the measured optimizations for topology snapshots and redundant cluster-time updates. Include the rejected preference in transaction selection errors. Name the connection that a server closed and label the error as the Node driver does. Attach the failing server and its error to selection timeouts. | `src/errors/driver.rs` unit tests, `tests/tls/run.sh`, `cli_uris`, `failpoint/shutdown_recovery`, `failpoint/command_failures`, `server_arguments`, and streaming monitor recovery on a disposable replica set. |
| Ended session transaction state | Expose the terminal transaction state so the shell can retain it after returning a session to the pool. | `server_arguments` and `session_state`. |
| Explicit X.509 subject | Send the certificate subject in the authentication command's `user` field. | `tests/tls/run.sh` covers explicit and implicit subjects and a mismatched subject. |
| Shell server compatibility | Accept MongoDB 4.0 and 4.2 wire versions and complete their final SCRAM acknowledgement after verifying the server proof. | `tests/compatibility/legacy.sh`. |
| SRV polling shutdown | Stop SRV polling when the client shuts down so closing or replacing a connection does not wait for the 60 second rescan. | `tests/srv/run.sh` |
| Raw command read concern | Let causal and snapshot sessions add their timestamp to a read concern already present in a raw command. Mark the raw commands that take a causal read concern. | `tests/test_session.sh` |

Prompt roles come from public SDAM events. The shell sets `DriverInfo` for
its identity and uses the driver's OS metadata. URI compressor validation
is in the shell, while the stock driver negotiates and uses the bundled
zlib, Snappy, and Zstandard implementations. This deliberately differs
from a reference mongosh distribution that is missing its optional Node
codec modules.

The topology performance patches were rechecked with five debug runs each
of 2,000 pings and 2,000 indexed `findOne()` calls against a local replica set.
Removing shared snapshots cost 11% CPU on ping and saved 6% on `findOne()`.
On that build, also removing the cluster-time guard cost another 7% and 14%
respectively. Both optimizations are retained for now.

## Upgrading the driver

1. Unpack the pristine published `.crate` archive. The current version can
   also come from Cargo's registry source cache.
2. Run `python3 scripts/vendor-patches.py mongodb`
   to verify that the current patch series reconstructs the vendored sources.
3. Try the series on the new version with
   `python3 scripts/vendor-patches.py mongodb --upstream /path/to/pristine/mongodb-NEW --apply /tmp/mongodb-NEW-patched`.
   Inspect conflicts against the contracts above and omit changes the new
   release already provides.
4. Update the vendored source, manifest, and lockfile. Rebuild and run the
   tests for each retained contract. Update the patch manifest if the file
   layout changed, then regenerate the series with `--refresh` against the
   new pristine release. Run the verification command from step 2 again.

The vendored tree stays directly buildable by Cargo. The refresh command
generates the patch files from the exact published source and checks that
applying them reproduces the tree.
