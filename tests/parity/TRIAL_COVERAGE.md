# Parity trial coverage

The six trial reports used different revisions of mongo-sh. The audit cases
use mongosh 2.14.4 and MongoDB 8.0.32 for reference results. Earlier fixtures
include other versions. The current replay determines whether a historical
discrepancy still reproduces.

| Wave | Main findings and the corresponding replay cases |
| --- | --- |
| 1 | BSON, globals, formatting and settings in `trial_bson`, `trial_surface`, `trial_inspect`, `trial_config` and `wave_audit_runtime`. CRUD, bulk and cursor state in `trial_crud`, `crud_explain_bulk`, `trial_cursor` and `trial_client_bulk`. CLI and connection parsing in `trial_cli`, `trial_more_cli` and `trial_uri`. Auth, admin, sessions and sharding in `trial_admin`, `wave_connections`, `trial_sessions`, `secondary_trial`, `mongos_trial` and `mongos_supplement`. Replica-set seed routing in `replica_trials.py`. |
| 2 | Strict mode, redeclaration and incomplete input in `strict_syntax`, `strict_syntax_repl`, `trial_declarations`, `trial_repl_eof_*` and `wave_repl_strict`. Proxy, BSON and numeric boundaries in `wave_inspect`, `wave_bson`, `wave4_conversion` and `wave_server`. Cursor wire behavior and server errors in `aggregation_wire`, `wave4_wire`, `mongos_wave` and `wire_trials.py`. |
| 3 | Map conversion, UUID identity, explicit `$db`, auth and close semantics in `map_compat`, `wave_bson`, `command_database`, `wave_connections` and `wave_audit_server`. Capped cursors, views and rename behavior in `wave_collections`. TLS trust in `tests/tls/run.sh` and terminal formatting and editing in `terminal.py` and `terminal_wave4.py`. |
| 4 | Bulk ordering and upsert IDs in `wave4_bulk`. Async callbacks, error propagation, timers and changes in `wave4_async` and `wave_changes`. File, conversion and wire cases in `wave4_files`, `wave4_conversion`, `wave4_wire` and `wave_audit_server`. Retry behavior in `failpoint/wave4_retry`, `failpoint/retry_reads` and `failpoint/wave_audit`. Transaction and selection sequencing in `transaction_sequence.py`. |
| 5 | Argument encoding, signals, closed stdout and recursion in `process_wave56.py`. API, explain and bulk error differences in `wave56_bson`, `wave56_server`, `wave56_surface` and `wave_audit_runtime`. TLS PEM ordering and URI password encoding in `tests/tls/run.sh`. Malformed replies, command field order and dead seeds in `wire_trials.py`. |
| 6 | Per-operation sessions, field names, batch boundaries, RegExp retrieval and change-stream BSON conversion in `wave56_server`. BSON coercion and help metadata in `wave56_bson` and `wave_audit_runtime`. Cursor reply sequences and topology hellos in `wire_trials.py`. Member loss and cross-shell BSON exchange in `replica_trials.py`. Filesystem byte handling in `process_wave56.py` and socket timeout in `wave56_cli`. |

For full diffs of both previously recorded and newly observed transcript
differences, set `PARITY_SHOW_KNOWN=1`. The output still labels known
differences separately, and the exit status still flags unexpected differences.

```sh
PARITY_SHOW_KNOWN=1 bash tests/parity/parity.sh wave_audit_runtime wave_audit_server wave_audit_cli
python3 tests/parity/wire_trials.py
python3 tests/parity/process_wave56.py
python3 tests/parity/replica_trials.py --reference /path/to/mongosh-2.14.4
```

The failpoint cases must be selected by name on a disposable MongoDB replica set
started with `enableTestCommands=true`. The sharded and secondary cases have
their own deployment requirements. The live replica script creates and removes
its own Docker container.

### Parity lanes and result files

Set `PARITY_LANE=offline` to replay the explicit server-free CLI fixtures.
The `replica`, `failpoint`, `sharded`, `secondary` and `standalone` lanes
select fixtures for those environments. Explicit case arguments continue to
work, and the default runs the replica and offline lanes.

Set `PARITY_RESULTS` to a report path to write schema version 1 JSON alongside
the human-readable summary. Each transcript records its case ID, topology,
outcome, and expected and actual SHA-256 fingerprints of the normalized
output. A missing transcript is an infrastructure failure with exit status 2.
Unexpected differences use exit status 1.

A known-difference entry can start its reason with `sha256=<actual fingerprint>`
to accept only that normalized candidate outcome. Existing reason-only entries
retain their original behavior. A resolved difference is reported as stale in
either form.

The API and BSON cases replay reported outcome families with representative
inputs. The complete generated fuzz matrices and performance runs are research
artifacts. Timings, randomized values and server-ordering flakes were omitted
from the transcript expectations. The startup timer test accepts both observed
mongosh outcomes around pipe EOF. The broader downgrade, replica-set pause,
and cross-shell exchange matrices are outside these portable replays.
