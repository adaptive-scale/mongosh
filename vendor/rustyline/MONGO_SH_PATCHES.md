Rustyline 18.0.1 from crates.io. The completion confirmation prompt and pager
pass Ctrl+C back to the main editing loop so it clears the interrupted input.

The Unix reader watches the resize signal pipe while input is idle. The editor
recalculates the prompt layout and redraws the current input on resize.


| Contract | Editor code to review | Shell verification |
| --- | --- | --- |
| Ctrl+C leaves completion confirmation and pager modes | `src/lib.rs` | Run `tests/parity/terminal.py --uri <disposable-server-uri>` to cover completion paging and interruption |
| Resize repaints the prompt even while input is idle | `src/tty/unix.rs`, `src/lib.rs` | Run `tests/parity/terminal.py` and check prompt redraw on resize |
| Unread terminal input survives a readline boundary | Cargo's `buffer-redux` feature and terminal input creation | Run the paste, bracketed paste and line-by-line probes in `tests/parity/terminal.py` |

When upgrading, compare the vendored code with the published 18.0.1 crate.
Carry forward the local changes against the new published sources while the
corresponding PTY checks still depend on them. Check the resulting delta and
run the terminal probes against the new build.
