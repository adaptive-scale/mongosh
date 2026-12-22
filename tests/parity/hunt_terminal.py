#!/usr/bin/env python3
"""Check terminal behavior and tab completion that mongosh 2.14.4 provides.

Usage: python3 tests/parity/hunt_terminal.py [path/to/shell] [--uri URI] [--only NAME]

Every check passes with mongosh 2.14.4. The completion checks need --uri with
credentials that may write; they use and drop a parity_hunt_terminal database.
"""

import argparse
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import os
import re
import subprocess
import sys
import tempfile
import time

from pty_fixture import spawn_terminal
from terminal import DIRECTORY, environment


DATABASE = f"parity_hunt_terminal_{os.getpid()}"
RC_DATABASE = "parity_hunt_from_rc"
SETUP = f"""
const target = db.getSiblingDB("{DATABASE}");
target.dropDatabase();
target.people.insertOne({{name: "a", homeAddress: {{city: "x"}}}});
"""


def settle(terminal, seconds=0.4):
    """Read until the terminal has been quiet for a while."""
    output = b""
    while chunk := terminal.read(None, seconds)[0]:
        output += chunk
    return output


def interrupt_skips_user_handlers(terminal):
    terminal.send(b"try { sleep(8000) } catch (e) { print('cau' + 'ght') } finally { print('fin' + 'ally') }\n")
    settle(terminal)
    terminal.send(b"\x03")
    output = settle(terminal, 0.8)
    return b"caught" not in output and b"finally" not in output.replace(b"} finally {", b"")


def interrupt_stops_a_pending_promise(terminal):
    terminal.send(b"new Promise(() => {})\n")
    if terminal.read(rb"Uncaught", 2)[1]:
        return False
    terminal.send(b"\x03")
    return terminal.read(rb"Stopping execution", 8)[1]


def interrupt_with_text_only_clears_the_line(terminal):
    terminal.send(b"abc")
    settle(terminal)
    terminal.send(b"\x03")
    return b"To exit" not in settle(terminal)


def timers_run_at_an_idle_prompt(terminal):
    terminal.send(b"setTimeout(() => print('ti' + 'ck'), 200); 5\n")
    return terminal.read(rb"[\r\n> ]tick", 8)[1]


def timer_errors_appear_at_an_idle_prompt(terminal):
    terminal.send(b"setTimeout(() => { throw new Error('la' + 'te') }, 200); 5\n")
    return terminal.read(rb"Error: late", 8)[1]


def async_prompt_is_awaited(terminal):
    terminal.send(b"prompt = async () => 'awa' + 'ited> '\n")
    return terminal.read(rb"[\r\n]awaited> $", 8)[1]


def non_string_prompt_falls_back(terminal):
    terminal.send(b"prompt = () => ({ a: 1 })\n")
    return b"[object Object]" not in settle(terminal, 0.8)


def editor_mode_evaluates_a_block(terminal):
    terminal.send(b".editor\n")
    settle(terminal)
    terminal.send(b"40 +\n2\n")
    settle(terminal)
    terminal.send(b"\x04")
    return terminal.read(rb"[\r\n]42[\r\n]", 8)[1]


def completes(text, expected):
    def check(terminal):
        terminal.send(text)
        settle(terminal)
        output = text
        # mongosh samples documents on the first Tab, which can take seconds.
        # A second Tab lists the candidates when there are several.
        for _ in range(3):
            terminal.send(b"\t")
            deadline = time.monotonic() + 4
            while time.monotonic() < deadline:
                output += terminal.read(None, 0.25)[0]
                if expected in re.sub(rb"\s*[\r\n]\s*|\x07", b" ", output):
                    return True
        return False
    return check


def rc_syntax_error_is_reported(terminal):
    return b"SyntaxError" in terminal.startup


def rc_runs_shell_commands(terminal):
    terminal.send(b"'now ' + db.getName()\n")
    return terminal.read(b"now " + RC_DATABASE.encode(), 8)[1]


RC_FILES = {
    "rc-syntax-error": "let let",
    "rc-shell-command": f"use {RC_DATABASE}\n",
}
OFFLINE = {
    "interrupt-skips-user-handlers": interrupt_skips_user_handlers,
    "interrupt-pending-promise": interrupt_stops_a_pending_promise,
    "interrupt-clears-line": interrupt_with_text_only_clears_the_line,
    "timer-at-prompt": timers_run_at_an_idle_prompt,
    "timer-error-at-prompt": timer_errors_appear_at_an_idle_prompt,
    "async-prompt": async_prompt_is_awaited,
    "non-string-prompt": non_string_prompt_falls_back,
    "editor-mode": editor_mode_evaluates_a_block,
    "rc-syntax-error": rc_syntax_error_is_reported,
}
SERVER = {
    "rc-shell-command": rc_runs_shell_commands,
    "complete-stage": completes(b"db.people.aggregate([{ $ma", b"$match"),
    "complete-accumulator": completes(b"db.people.aggregate([{ $group: { _id: null, t: { $su", b"$sum"),
    "complete-field": completes(b"db.people.find({ homeA", b"homeAddress"),
    "complete-sibling-collection": completes(f"db.getSiblingDB('{DATABASE}').peo".encode(), b"people"),
    "complete-option": completes(b"db.createCollection('x', { cap", b"capped"),
}


def run(binary, name, check, uri):
    with tempfile.TemporaryDirectory(prefix="hunt-terminal-") as home:
        if name in RC_FILES:
            Path(home, ".mongoshrc.js").write_text(RC_FILES[name])
        with spawn_terminal([binary, uri or "--nodb", "--quiet"], environment(home), size=(60, 160)) as terminal:
            terminal.startup = terminal.expect(rb"> \r?$", seconds=20) + settle(terminal)
            try:
                return name, check(terminal)
            except RuntimeError as error:
                print(f"{name}: {error}", file=sys.stderr)
                return name, False


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("shell", nargs="?", default=str(DIRECTORY.parent.parent / "target/debug/mongo-sh"))
    parser.add_argument("--uri", help="deployment for the completion checks, without a database name")
    parser.add_argument("--only", action="append", help="run one named check")
    args = parser.parse_args()
    binary = str(Path(args.shell).resolve())

    checks = [(name, check, None) for name, check in OFFLINE.items()]
    if args.uri:
        subprocess.run([binary, args.uri, "--quiet", "--eval", SETUP], check=True, stdout=subprocess.DEVNULL)
        base, _, options = args.uri.partition("?")
        uri = f"{base.rstrip('/')}/{DATABASE}?{options}"
        checks += [(name, check, uri) for name, check in SERVER.items()]
    if args.only:
        checks = [check for check in checks if check[0] in args.only]
    try:
        with ThreadPoolExecutor(4) as executor:
            results = list(executor.map(lambda check: run(binary, *check), checks))
    finally:
        if args.uri:
            subprocess.run([binary, args.uri, "--quiet", "--eval", f'db.getSiblingDB("{DATABASE}").dropDatabase()'],
                           check=True, stdout=subprocess.DEVNULL)
    for name, passed in results:
        print(f"{'PASS' if passed else 'FAIL'} {name}")
    failures = sum(not passed for _, passed in results)
    print(f"{len(results) - failures}/{len(results)} terminal checks passed")
    return bool(failures)


if __name__ == "__main__":
    sys.exit(main())
