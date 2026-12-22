Rustyline 18.0.1 from crates.io. The reproducible patch series is in
[rustyline-patches](../rustyline-patches/series); `make vendor-check` verifies it.

The completion confirmation prompt and pager
pass Ctrl+C back to the main editing loop so it clears the interrupted input.
The pager also resumes editing on Escape and sends Enter through normal input
validation. Space still advances the completion list. The Unix reader preserves
the terminal interrupt binding when it arrives immediately after Escape.

The Unix reader watches the resize signal pipe while input is idle. The editor
recalculates the prompt layout and redraws the current input on resize.
The helper can also supply a timeout for application work. The editor clears
and redraws the current input around the callback on the editing thread.

An invalid UTF-8 byte is read as U+FFFD instead of ending the session. The
completion pager counts candidates in usize, so more than 65,535 do not panic.

FileHistory exposes its snapshot codec so the pipe REPL can repair UTF-8
and rewrite the file atomically, including after trimming all entries.


| Contract | Editor code to review | Shell verification |
| --- | --- | --- |
| Completion paging preserves Escape, Enter, and Ctrl+C behavior | `src/lib.rs`, `src/tty/unix.rs` | Run `tests/parity/terminal.py --uri <disposable-server-uri>` to cover completion paging, submission, and recovery |
| Resize repaints the prompt even while input is idle | `src/tty/unix.rs`, `src/lib.rs` | Run `tests/parity/terminal.py` and check prompt redraw on resize |
| Timers run while waiting for the next command | `src/keymap.rs`, `src/edit.rs`, `src/tty/` | Run the idle timer checks in `tests/parity/hunt_terminal.py` |
| Invalid UTF-8 input and very long completion lists keep the session alive | `src/tty/unix.rs`, `src/lib.rs` | Run the recovery checks in `tests/parity/terminal.py` |
| Pipe history retains the native format after normalization | `src/history.rs` | Run the history probes in `tests/parity/process_wave56.py` |
| Unread terminal input survives a readline boundary | Cargo's `buffer-redux` feature and terminal input creation | Run the paste, bracketed paste and line-by-line probes in `tests/parity/terminal.py` |

When upgrading, apply the series to the new published crate with
`scripts/vendor-patches.py`, resolve what no longer applies, and update the
version and checksum in the series file. Run it again with `--refresh`, then
run the terminal probes against the new build.
