# Plan for mongosh compatibility

Proposed on 2026-12-17 against commit `d777574`. Implementation has not started.

## Goal

Make `mongo-sh` dependable for database administration, application scripts and interactive use while keeping the small, self-contained Rust binary. Prioritize operations that can change data, weaken consistency guarantees or skip results. Decide separately how much Node.js compatibility to support.

## Baseline

The audit used an isolated, authenticated, single-node MongoDB 8.0.40 replica set and [mongosh 2.14.4](https://www.mongodb.com/docs/mongodb-shell/changelog/). These results measure specific tests and API names. They do not establish an overall percentage of feature completeness.

| Check | Result |
| --- | --- |
| Rust unit tests | 21 of 21 passed |
| [Recorded mongosh 2.12.0 baseline](Readme.md#compatibility-with-mongosh) | 534 of 546 cases matched on MongoDB 8.0.32 |
| Fresh mongosh 2.14.4 comparison | 532 of 546 matched, with 12 [known differences](tests/parity/known-differences.txt) and two new differences |
| Method names across 12 sampled shell objects | 328 of 330 present, including some stubs. The missing methods were `Mongo.connect()` and `Session.bulkWrite()`. |
| Long options in [mongosh help](tests/parity/expected/cli/33.txt) | [The parser](src/cli.rs) recognizes 29 of 46. Recognition does not guarantee support. |

Both new differences, `bson:42` and `roundtrip:4`, concern enumerable `ObjectId` properties. Replaying the older fixtures on 8.0.40 also changes the literal server version in `crud:44`. Keep that environment difference separate from shell regressions.

## Phase 1 — Proposed first PR

Fix the seven differences reproduced outside the existing suite. Add a failing regression case for each before changing behavior. Compare the returned value, error and persisted state with the reference shell.

| Priority | Work | Acceptance test |
| --- | --- | --- |
| P0 | [Honor update explain options](src/collection/writes.rs) | Run `updateOne` and `updateMany` with `{ explain: "queryPlanner" }`. Each returns a plan and leaves all matching documents unchanged. Ordinary updates still write. |
| P0 | [Wait for async transaction callbacks](src/session.rs) | Insert through the session before and after an `await`, then reject. A separate session sees neither document. A successful callback commits once and returns its resolved value. Preserve synchronous callback behavior. |
| P0 | [Apply URI write concern](src/collection/writes.rs) | On a single-node replica set, an insert with URI `w=2&wtimeoutMS=1000` reports a write concern error. Check an explicit operation override and avoid adding per-operation write concern inside a transaction. A write concern error can still leave a stored document. |
| P0 | [Advance change stream tokens as events are consumed](src/cursor/batch.rs) | Verify that events 1 and 2 arrived in the same batch. Consume only 1, capture `getResumeToken()`, reopen with `resumeAfter`, then insert 3. The next events must be 2 then 3, each exactly once. Also test empty and fully consumed batches. |
| P1 | [Propagate connection read concern](src/cursor/find.rs) | After `setReadConcern("majority")`, verify that both `find` and `aggregate` send the requested level. Inspect commands using the database profiler in the isolated fixture and restore its prior settings. Test explicit overrides. |
| P1 | [Await cursor callbacks](src/cursor.rs) | With three documents, `forEach(async () => false)` invokes the callback once. Verify ordered execution, rejected promises and synchronous callbacks. |
| P1 | [Keep the active connection consistent](src/shell.rs) | Start with `--nodb`, assign `db = connect(uri)`, then verify `use`, `show dbs` and `db.getName()` operate on that connection. Verify the disconnected case still reports an error. |

### Verification before opening the PR

- [ ] Add cases to [the parity suite](tests/parity/cases) or focused integration tests. Use bounded waits for change streams. Verify that each case catches the original failure.
- [ ] Run `cargo test --locked` and the applicable end-to-end tests against a disposable deployment. Keep test credentials out of version control.
- [ ] Run the reference shell and candidate against the same server version. Pin both versions and record them in the PR. Use a temporary copy of the suite for fresh reference output.
- [ ] Review every difference in stdout, stderr and exit status. Require all seven regressions to pass and no new unexplained failures. Account for the two existing `ObjectId` differences separately.
- [ ] Update the README with verified behavior, remaining limitations and the new test totals.

Use a dedicated test server. [The parity runner](tests/parity/parity.sh) deletes databases, users and roles with the `parity_` prefix, and `--record` replaces expected output.

## Follow-up phases

### Phase 2 — Driver behavior and sessions

- [ ] Use [Rust driver operations](src/native.rs) where they provide [retryable writes](https://www.mongodb.com/docs/manual/core/retryable-writes/) and correct session handling. Preserve raw command access and shell result shapes. Test transient failures, replica set elections and `--retryWrites=false`.
- [ ] Verify read preference, read and write concern precedence, transaction retry labels and ambiguous commit outcomes on a multi-node replica set.
- [ ] Add [`Session.bulkWrite()`](https://www.mongodb.com/docs/manual/reference/method/mongo.bulkwrite/). Handle command size limits, every result batch, partial errors and verbose result maps for cross-namespace writes.
- [ ] Test async cursor transforms, cursor cleanup, cancellation and change stream resumption across batches.

### Phase 3 — Shell, BSON and administration

- [ ] Address `ObjectId` property differences, missing `Long` helpers and EJSON behavior. Review the 12 known differences individually and document intentional deviations.
- [ ] Complete connection helpers and sharding options such as `sh.listShards(filter)`. Test against a real sharded deployment.
- [ ] Implement `history()`, `log`, `edit`, schema-aware completion and [shell settings](https://www.mongodb.com/docs/mongodb-shell/reference/configure-shell-settings/) for history, redaction and stack traces. Review help, CLI validation and error output.
- [ ] Run the compatibility suite in CI with pinned references and a separate check for newer mongosh releases.

### Phase 4 — Enterprise authentication and TLS

- [ ] Cover OIDC, AWS IAM, Kerberos and Windows SSPI. Validate supported flows against representative test environments.
- [x] Review missing [CLI options](https://www.mongodb.com/docs/mongodb-shell/reference/options/) and driver features for encrypted private keys, certificate selectors, revocation lists, disabled protocols and FIPS mode. Report unsupported configurations clearly. Done in 2.0.1: every TLS option is implemented (`src/tls`, vendored driver patch), covered by `tests/tls/run.sh`; FIPS needs a `--features fips` build.

### Phase 5 — Encryption and Atlas

- [ ] Implement client-side field level encryption, Queryable Encryption, key vault and KMS integration. Test encryption, decryption, key rotation and failure cases.
- [ ] Add Atlas Stream Processing `sp` helpers and verify Atlas-specific commands against a test deployment.

### Phase 6 — JavaScript runtime decision

- [ ] Inventory scripts that depend on [Node.js modules](https://www.mongodb.com/docs/mongodb-shell/write-scripts/require-external-modules/), `require()`, npm, snippets, `process`, `Buffer` and `fs`.
- [ ] Compare a limited QuickJS compatibility layer with an optional Node.js runtime. Measure script coverage, binary size, startup time and maintenance cost before choosing a direction. Record explicit decisions on telemetry and other intentional differences.

## Preliminary effort

For one experienced engineer, the initial estimates are 1–2 weeks for phase 1, 3–5 for phase 2, 2–4 for phase 3, 3–6 for phase 4 and 4–8 for phase 5. The first three phases total **6–11 weeks**. Revisit these estimates after the first PR and after confirming access to representative deployments. Phase 6 requires a separate estimate once the runtime scope is clear.
