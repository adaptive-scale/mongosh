# mongo-sh patches to the MongoDB Rust driver

The shell builds against the published `mongodb` 3.9.1 crate with the patches in
[series](series). `make vendor` writes the result to `vendor/mongodb`, where the
`[patch.crates-io]` entry in the top-level `Cargo.toml` finds it.

| Patch | Contract | Verification |
| --- | --- | --- |
| Handshake metadata limit | Truncate the BSON `client` subdocument at 512 bytes. Speculative authentication and the other handshake fields are outside that budget. This is a standalone candidate for upstream. | Capture the initial authenticated `hello` with long client metadata. |
| Raw commands and cursor close | Opt eligible shell operations into driver retries, attach the retryable-write error label, retry a write whose reply carries a retryable write concern error, and dispatch empty raw commands with the session field first. Await an explicit cursor close on its original server and session. | `read_write_concerns`, `failpoint/recovery`, `failpoint/retry_writes`, `failpoint/retry_reads`, `aggregation_wire`, and `tests/parity/wire_trials.py`. |
| Application transport options | Pass the shell's library-backed TLS configuration to rustls and apply `socketTimeoutMS` to stalled application I/O. Monitor and pool handshakes use their own timeouts. | `tests/tls/run.sh` and the socket timeout case in `cli_socket_timeout`. |
| Topology recovery | Recheck a server promptly after a state-change error, including a shutdown reply that clears its pool. Preserve the command error if reselection times out. Skip updates that repeat the cluster time the topology already knows. Include the rejected preference in transaction selection errors. Name the connection that a server closed and label the error as the Node driver does. Attach the failing server and its error to selection timeouts. | `src/errors/driver.rs` unit tests, `tests/tls/run.sh`, `cli_uris`, `failpoint/shutdown_recovery`, `failpoint/command_failures`, `server_arguments`, and streaming monitor recovery on a disposable replica set. |
| Ended session transaction state | Expose the terminal transaction state so the shell can retain it after returning a session to the pool. | `server_arguments` and `session_state`. |
| Explicit X.509 subject | Send the certificate subject in the authentication command's `user` field. | `tests/tls/run.sh` covers explicit and implicit subjects and a mismatched subject. |
| Shell server compatibility | Accept MongoDB 4.0 and 4.2 wire versions and complete their final SCRAM acknowledgement after verifying the server proof. | `tests/compatibility/legacy.sh`. |
| SRV polling shutdown | Stop SRV polling when the client shuts down so closing or replacing a connection does not wait for the 60 second rescan. | `tests/srv/run.sh` |
| Raw command read concern | Let causal and snapshot sessions add their timestamp to a read concern already present in a raw command. Mark the raw commands that take a causal read concern. | `transactions` |
| Client-side encryption | Supply the cryptography that the bundled libmongocrypt is built without: AES from the `aes` crate, and hashes, random values and RSA signatures from `ring`. With the `fips` feature, all of these come from the FIPS module of aws-lc instead. `ClientEncryption::run()` lets the shell run the operations of libmongocrypt that the driver has no method for, such as rewrapping keys. An operation without output, such as rewrapping when no key matches, returns an empty document. | The `encryption` checks |

Prompt roles come from public SDAM events. The shell sets `DriverInfo` for
its identity and uses the driver's OS metadata. URI compressor validation
is in the shell, while the stock driver negotiates and uses the bundled
zlib, Snappy, and Zstandard implementations. This deliberately differs
from a reference mongosh distribution that is missing its optional Node
codec modules.

The cluster-time check is the only performance patch. In five debug runs each of
2,000 pings and 2,000 indexed `findOne()` calls against a local replica set,
removing it cost 7% and 14% CPU. An earlier series also shared topology
snapshots, which saved 11% on ping, cost 6% on `findOne()`, and touched five
files, so it was dropped. Seven later runs of 300 calls each showed no difference
without it.

## Upgrading the driver

1. Change the version and checksum in the series file. With a wrong checksum,
   `python3 scripts/vendor.py mongodb` prints the actual one.
2. Run `python3 scripts/vendor.py mongodb --reject`. It applies what still
   applies and leaves the rest in `.rej` files next to the sources.
3. Resolve these in `vendor/mongodb` against the contracts above, and omit
   changes that the new release already has. Then run
   `python3 scripts/vendor.py mongodb --refresh`.
4. Update `Cargo.lock`, rebuild and run the tests for each contract.
