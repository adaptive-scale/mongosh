# Parity coverage

Every case is named after the feature it covers. The transcripts in `expected/`
come from mongosh 2.14.4 on MongoDB 8.0.32, except for some older cases that
were recorded with 2.12.0. The server image has another mongosh, so set
`PARITY_REFERENCE` to the documented version when recording. A failing case is a
regression, an open bug, or an intentional change that needs an entry with a
reason in `known-differences.txt`.

## Cases

| Feature | Cases |
| --- | --- |
| BSON types and their methods | `bson`, `bson_constructors`, `bson_methods`, `bson_values`, `bson_parsing`, `bson_arguments`, `bson_coercion`, `bson_edges`, `bson_helpers`, `bson_rounding`, `bson_vectors`, `bson_instanceof` |
| Conversion to and from BSON and EJSON | `bson_encoding`, `bson_getters`, `ejson`, `roundtrip`, `map_compat`, `document_limits`, `depth_limits` |
| CRUD and bulk writes | `crud`, `crud_results`, `crud_options`, `crud_option_values`, `crud_validation`, `crud_explain_bulk`, `bulk`, `bulk_ordering`, `client_bulk`, `find_and_modify`, `queries`, `query_operators`, `update_operators`, `read_write_concerns` |
| Cursors, aggregation and change streams | `cursor`, `cursor_methods`, `cursor_state`, `aggregation`, `aggregation_wire`, `change_streams`, `async_results`, `explain` |
| Collections and indexes | `collection`, `collection_management`, `collection_types`, `indexes` |
| Databases, users and server commands | `database`, `admin_helpers`, `admin_errors`, `legacy_admin`, `command_database`, `command_replies`, `server_commands`, `server_helpers`, `server_results`, `server_arguments` |
| Sessions, transactions and connections | `sessions`, `session_state`, `transactions`, `collection_sessions`, `connections`, `uri` |
| Argument validation | `api_arguments`, `method_argument_types`, `option_types`, `operation_validation`, `operation_results`, `sharding_arguments` |
| Replication and sharding helpers | `replication_info`, `sharding_on_replica_set`, `mongos_*`, `secondary_*`, `standalone_*` |
| JavaScript syntax, builtins and engine messages | `language`, `syntax`, `strict_syntax`, `declarations`, `builtins`, `builtin_inspection`, `array_callbacks`, `async_callbacks`, `engine_messages`, `intl`, `locale` |
| Inspection and printing | `inspect`, `inspect_*`, `inspection_compat`, `deepinspect`, `display`, `values`, `result_conditions`, `console_table`, `error_display` |
| Shell globals, help and settings | `shell`, `shell_globals`, `shell_methods`, `runtime_globals`, `runtime_compat`, `api_surface`, `help_metadata`, `config`, `config_*` |
| Scripts | `scripts`, `scripting`, `script_files`, `load_paths`, `replaced_globals` |
| Command line | `cli`, `cli_*`, `shell_modes` |
| Node.js modules | `node_*` |
| Piped REPL sessions | `session`, `repl_*`, `strict_syntax_repl` |
| Injected server failures | `failpoint/*` |

`replaced_globals` holds scripts that replace builtins before using the shell
API. `result_conditions` holds snippets chosen because they notice a flipped
condition in the source that no other case noticed.

## Lanes

The default run replays the `replica` and `offline` lanes. Set `PARITY_LANE` to
`offline`, `replica`, `failpoint`, `sharded`, `secondary` or `standalone` to
select one. Naming cases on the command line always works. The failpoint cases
need a disposable replica set started with `enableTestCommands=true` and without
access control, since they also connect without credentials. The
sharded, secondary and standalone cases need such a deployment.

## Checks outside the transcripts

`make verify` runs these too, except the two that need a mongosh binary.

| Script | What it checks | Needs |
| --- | --- | --- |
| `terminal.py` | Editing, completion, colors, Ctrl+C, timers at an idle prompt, prompts, `.editor`, startup files, settings, history, and scripts that use `readline` and `tty`, in a real terminal | `--uri` for the connected checks |
| `process.py` | Invalid argument and file bytes, piped input, signals, closed or full stdout, recursion depth, and what quitting leaves on the server | `--uri` for the connected checks |
| `wire_trials.py` | The commands sent and the topology changes handled, against a scripted server | Nothing |
| `transaction_sequence.py` | Transaction commands and session shutdown compared with a real mongosh | A mongosh binary and a replica set |
| `replica_trials.py` | Elections, pauses and restarts, compared with a real mongosh | Docker |

```sh
python3 tests/parity/terminal.py /path/to/shell --uri "mongodb://user:password@127.0.0.1:27017/?authSource=admin"
python3 tests/parity/replica_trials.py --reference /path/to/mongosh-2.14.4
```

## Results

`PARITY_SHOW_KNOWN=1` prints full diffs for the known differences too. They stay
labelled separately, and only unexpected differences fail the run.

Set `PARITY_RESULTS` to a report path to write schema version 1 JSON alongside
the summary. Each transcript records its case ID, topology, outcome, and the
SHA-256 fingerprints of the normalized expected and actual output. A missing
transcript is an infrastructure failure with exit status 2; unexpected
differences use exit status 1.

A known difference may change its output but not its exit status, so a crash is
still noticed. An entry whose snippet matches again is reported as stale.

Generated fuzz matrices, timings, randomized values and results that depend on
server ordering are not part of the transcripts.
