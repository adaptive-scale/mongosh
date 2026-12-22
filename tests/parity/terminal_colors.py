#!/usr/bin/env python3
"""Compare input highlighting and value coloring for a shell on a PTY or pipe."""

import argparse
import os
from pathlib import Path
import re
import subprocess
import tempfile

from pty_fixture import ANSI, spawn_terminal
from terminal import PROMPT


CASES = (
    ({}, True, True, True),
    ({"NO_COLOR": "1"}, False, False, True),
    ({"FORCE_COLOR": "0"}, False, False, True),
    ({"TERM": "dumb"}, False, False, False),
    ({"TERM": "dumb", "FORCE_COLOR": "1"}, False, True, False),
    ({"FORCE_COLOR": "1"}, True, True, True),
    ({"FORCE_COLOR": "1", "NO_COLOR": "1"}, True, True, True),
    ({"TERM": None}, True, True, False),
)
YELLOW = re.compile(rb"\x1b\[33m")
TITLE = b"\x1b]0;"


def run_pty(args, env, interactive):
    with spawn_terminal(args, env) as terminal:
        if not interactive:
            output = terminal.read_to_end()
            status = terminal.wait()
            if status != 0:
                raise RuntimeError(f"PTY --eval exited with status {status}: {output!r}")
            return output
        start = terminal.expect(PROMPT, seconds=8, raw=True)
        terminal.send(b"40 + 2")
        typed = terminal.expect(rb"(?:40 \+ 2|\+ 2)\r?$", seconds=8, raw=True)
        terminal.send(b"\r")
        result = terminal.expect(rb"[\r\n]42[\r\n]", seconds=8, raw=True)
        return typed, result, start


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", nargs="?", type=Path, default=Path("target/debug/mongo-sh"))
    args = parser.parse_args()
    base = [str(args.binary.resolve()), "--nodb", "--quiet"]
    for settings, typing_color, result_color, has_title in CASES:
        with tempfile.TemporaryDirectory() as home:
            env = {**os.environ, "HOME": home, "TERM": "xterm-256color"}
            for variable in ("NO_COLOR", "FORCE_COLOR", "CLICOLOR", "CLICOLOR_FORCE"):
                env.pop(variable, None)
            for variable, value in settings.items():
                if value is None:
                    env.pop(variable, None)
                else:
                    env[variable] = value
            typed, result, start = run_pty(base, env, interactive=True)
            assert bool(YELLOW.search(typed)) == typing_color, (settings, "input", typed)
            assert bool(YELLOW.search(result)) == result_color, (settings, "result", result)
            assert (TITLE in start) == has_title, (settings, "interactive title", start)
            eval_args = base + ["--eval", "print(23); 42"]
            output = run_pty(eval_args, env, interactive=False)
            assert ANSI.sub(b"", output).replace(b"\r", b"") == b"23\n42\n", (settings, output)
            assert bool(YELLOW.search(output)) == result_color, (settings, "eval", output)
            assert (TITLE in output) == has_title, (settings, "eval title", output)
            piped = subprocess.run(eval_args, env=env, input=b"", capture_output=True, timeout=10, check=True)
            assert piped.stdout == b"23\n42\n" and not piped.stderr, (settings, piped.stdout, piped.stderr)
            repl = subprocess.run(base, env=env, input=b"40 + 2\nexit\n", capture_output=True, timeout=10, check=True)
            assert b"42" in repl.stdout and b"\x1b" not in repl.stdout + repl.stderr, (settings, repl.stdout, repl.stderr)
        print(f"PASS {settings or 'default color environment'}", flush=True)


if __name__ == "__main__":
    main()
