# mongo-sh patches to the MongoDB Rust driver

This is the `mongodb` crate 3.9.1 as published on crates.io, used through
`[patch.crates-io]` in the top-level `Cargo.toml`, with the changes below.

## `TlsOptions::rustls_client_config`

The driver builds its rustls configuration from a CA file, a client
certificate file and an "allow invalid certificates" flag. mongosh has more
TLS options than that (revocation lists, disabled protocol versions, host name
checks with rustls, certificates from the system store, FIPS mode), so
mongo-sh builds the rustls `ClientConfig` itself (`src/tls`) and passes it in.

- `src/client/options.rs`: a `rustls_client_config: Option<RustlsClientConfig>`
  field on `TlsOptions` (skipped by serde) and the `RustlsClientConfig`
  wrapper type (`Arc<rustls::ClientConfig>` with `Debug` and pointer
  equality).
- `src/runtime/tls_rustls.rs`: `make_rustls_config` returns a clone of that
  configuration when it is set.

## Retryable shell writes

`RunCommand::shell_retryable_write` lets the shell opt its collection write
helpers into the driver's existing retry loop, session handling, and transaction
number assignment. Plain `runCommand()` keeps the driver's default behavior.
For eligible shell writes, the operation also adds the Node driver's
`RetryableWriteError` label for retryable command error codes.

`RunCursorCommand::shell_retryable_read` lets the shell opt find and
read-only aggregation into the driver's retry loop. It uses `retryReads`
independently of `retryWrites`.

## Socket inactivity, shutdown recovery, and compression

`socketTimeoutMS` times out stalled reads and writes on authenticated application
connections. Pool handshakes and topology monitoring keep their own timeouts.
When a shutdown reply clears a server's pool, the monitor restarts its awaitable
hello promptly so a retry can reselect the server. Selection errors retain a
recorded shutdown command error as their cause.

Compressor negotiation follows URI order and includes recognized optional codecs
even when their implementation is absent. A regular command reports a missing
codec only when the server negotiated it. The shell's default build includes zlib.

## Explicit shell cursor close and handshake OS fields

The shell's explicit raw-cursor close awaits `killCursors` on the server
that opened the cursor, using its original session. Driver drop cleanup
continues to run asynchronously. The handshake includes the OS name,
release, and type, with the shell's platform and architecture spellings.
The 512-byte limit applies to the client metadata subdocument, including
when the handshake carries speculative authentication.

## Skip redundant topology cluster time updates

Command replies whose cluster time is already published skip the topology
worker. The worker also rechecks updates that raced with another reply and
publishes only on an advance. Command execution still awaits acknowledgment
for submitted updates, and session cluster and snapshot times update separately.

## Compatibility checks by patch

| Contract | Driver code to review | Shell verification |
| --- | --- | --- |
| Supply the shell's library-backed TLS configuration | `src/client/options.rs`, `src/runtime/tls_rustls.rs` | `tests/tls/run.sh` plus the TLS unit tests |
| Retry eligible collection writes and attach the server error label | `src/action/run_command.rs`, `src/operation/run_command.rs` | `failpoint/wave4_retry` and `failpoint/wave_audit` transcripts |
| Retry eligible cursor reads using the driver's read policy | `src/action/run_command.rs`, `src/operation/run_command.rs` | `failpoint/retry_reads` on a disposable replica set with test commands enabled |
| Time out application socket inactivity and preserve independent command limits | `src/cmap/conn/socket_timeout.rs`, `src/cmap/establish.rs` | `wave56_cli` socket timeout transcript |
| Reselect promptly after a shutdown reply clears the pool | `src/sdam/monitor.rs`, `src/sdam/topology.rs`, `src/client/executor.rs` | `failpoint/wave_audit` on a disposable replica set with test commands enabled |
| Negotiate compressors in URI order and report an unavailable codec on first use | `src/compression/compressors.rs`, `src/cmap/establish/handshake.rs` | `trial_uri` against a server offering snappy, zlib, and zstd |
| Await explicit cursor close on the original server and session | `src/cursor/raw_batch.rs` | `aggregation_wire`, `wave4_wire`, and the cursor cases in `tests/parity/wire_trials.py` |
| Preserve shell OS metadata and the handshake size limit | `src/cmap/establish/handshake.rs` | Inspect `hello.client.os` in a local wire capture and exercise authenticated topology setup with `tests/parity/replica_trials.py` |
| Keep topology and session times monotonic | `src/client/executor.rs`, `src/sdam/topology.rs`, `src/sdam/description/topology.rs` | Replica-set causal sessions, transactions, and failover |
| Render the prompt from the driver's monitored topology | `src/client.rs` (`shell_prompt_topology`) | Interactive prompts on standalone, replica set, and mongos connections |
| Share immutable topology snapshots and look up only eligible server handles during selection | `src/sdam/topology.rs`, `src/sdam/description/topology/server_selection.rs`, `src/client.rs` | Multi-member replica-set reads, retry routing, and failover |

## Upgrading the driver

Diff this vendor tree against the published 3.9.1 crate before changing the version.
Review the delta against the contracts in the table. Replace the upstream sources
from the new .crate archive and carry forward each compatibility change that
still has a failing verification case on the upstream release. Update the version
in the manifest and lockfile, then run the checks for each affected contract
along with the Rust unit suite. Review the reconstructed delta against the new
published crate as part of the upgrade.
