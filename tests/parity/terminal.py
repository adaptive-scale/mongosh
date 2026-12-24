#!/usr/bin/env python3
"""Check a shell in a real terminal against the behavior of mongosh 2.14.4.

Usage: python3 tests/parity/terminal.py [path/to/shell] [--uri URI] [--only TEXT]

The checks that need a server run only with --uri, whose credentials must be
allowed to write; they use and drop a database named parity_terminal_<pid>.
"""

import argparse
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import subprocess
import sys
import tempfile

import terminal_input
import terminal_session
import terminal_state
import terminal_streams
from terminal_checks import DIRECTORY


CHECKS = terminal_input.CHECKS + terminal_state.CHECKS + terminal_session.CHECKS + terminal_streams.CHECKS


def run(binary, check, uri):
    with tempfile.TemporaryDirectory(prefix="terminal-") as home:
        try:
            return bool(check.probe(binary, home, uri if check.server else None)), None
        except (AssertionError, RuntimeError, subprocess.SubprocessError) as error:
            return False, error


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("shell", nargs="?", type=Path, default=DIRECTORY / "../../target/debug/mongo-sh")
    parser.add_argument("--uri", help="server for the connected checks, without a database name")
    parser.add_argument("--only", action="append", help="run the checks whose label contains this text")
    parser.add_argument("--jobs", type=int, default=4, help="checks to run at once (default: 4)")
    args = parser.parse_args()
    binary = str(args.shell.resolve())
    checks = [check for check in CHECKS if (args.uri or not check.server)
              and (not args.only or any(text in check.label for text in args.only))]
    if not checks:
        parser.error("no checks selected")

    def server(script):
        if args.uri:
            subprocess.run([binary, args.uri, "--quiet", "--eval", script], check=True, stdout=subprocess.DEVNULL)

    failures = 0
    server(terminal_session.SETUP)
    try:
        with ThreadPoolExecutor(args.jobs) as executor:
            for check, (passed, error) in zip(checks, executor.map(lambda check: run(binary, check, args.uri), checks)):
                failures += not passed
                print(f"{'PASS' if passed else 'FAIL'} {check.label}{f': {error}' if error else ''}", flush=True)
    finally:
        server(terminal_session.CLEANUP)
    print(f"{len(checks) - failures}/{len(checks)} terminal checks passed")
    return bool(failures)


if __name__ == "__main__":
    sys.exit(main())
