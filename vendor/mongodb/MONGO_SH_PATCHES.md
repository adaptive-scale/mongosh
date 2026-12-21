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

## Explicit shell cursor close and handshake OS fields

The shell's explicit raw-cursor close awaits `killCursors` on the server
that opened the cursor, using its original session. Driver drop cleanup
continues to run asynchronously. The handshake includes the OS name,
release, and type, with the shell's platform and architecture spellings.
The 512-byte limit applies to the client metadata subdocument, including
when the handshake carries speculative authentication.

## Upgrading the driver

Replace this directory with the new release's source (from
`~/.cargo/registry/src/*/mongodb-<version>` after `cargo fetch`, or the
published `.crate` file), keep this file, re-apply the changes above
(search for "mongo-sh patch"), update the version in the top-level
`Cargo.toml` and run `cargo update -p mongodb`, `cargo test` and
`bash tests/tls/run.sh`.
