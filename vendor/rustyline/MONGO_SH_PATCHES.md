Rustyline 18.0.1 from crates.io. The completion confirmation prompt and pager
pass Ctrl+C back to the main editing loop so it clears the interrupted input.

The Unix reader watches the resize signal pipe while input is idle. The editor
recalculates the prompt layout and redraws the current input on resize.
