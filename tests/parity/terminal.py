#!/usr/bin/env python3
"""Run the opt-in terminal parity checks against a local shell binary.

Usage: python3 tests/parity/terminal.py [path/to/shell] [--strict]
"""

import argparse
from contextlib import contextmanager
import errno
import fcntl
import os
from pathlib import Path
import pty
import re
import select
import signal
import struct
import subprocess
import tempfile
import termios
import time


DIRECTORY = Path(__file__).resolve().parent
ANSI = re.compile(rb"\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07]*\x07)")
PROMPT = rb"(?:^|[\r\n])[ ]*> "


def environment(home):
    return {**os.environ, "HOME": home, "TERM": "xterm", "NO_COLOR": "1"}


class Terminal:
    def __init__(self, fd):
        self.fd = fd

    def send(self, value):
        os.write(self.fd, value)

    def read(self, pattern, seconds=4):
        deadline = time.monotonic() + seconds
        output = bytearray()
        while True:
            plain = ANSI.sub(b"", output)
            if re.search(pattern, plain):
                return plain, True
            remaining = deadline - time.monotonic()
            if remaining <= 0 or not select.select([self.fd], [], [], remaining)[0]:
                return plain, False
            try:
                chunk = os.read(self.fd, 8192)
            except OSError as error:
                if error.errno != errno.EIO:
                    raise
                chunk = b""
            if not chunk:
                raise RuntimeError("shell exited before the expected terminal output")
            output.extend(chunk)

    def expect(self, pattern):
        output, matched = self.read(pattern)
        if not matched:
            raise RuntimeError(f"expected terminal output {pattern!r} was absent")
        return output


@contextmanager
def interactive(binary, home):
    pid, fd = pty.fork()
    if pid == 0:
        fcntl.ioctl(0, termios.TIOCSWINSZ, struct.pack("HHHH", 24, 120, 0, 0))
        os.execve(binary, [binary, "--nodb", "--quiet"], environment(home))
    try:
        terminal = Terminal(fd)
        terminal.expect(PROMPT)
        yield terminal
    finally:
        try:
            os.kill(pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        os.close(fd)
        os.waitpid(pid, 0)


def paste(terminal):
    terminal.send(b"const pasted = {\n  a: 20,\n  b: 22\n}; print(pasted.a + pasted.b)\nprint(44)\n")
    _, completed = terminal.read(rb"[\r\n]42[\r\n]+[ ]*> \r*[^\r\n]*[\r\n]+44[\r\n]+[ ]*> ")
    if not completed:
        return False
    terminal.send(b"print(45)\n")
    return terminal.read(rb"[\r\n]45[\r\n]+[ ]*> ")[1]


def bracketed_paste(terminal):
    terminal.send(b"\x1b[200~const pasted = {\r\n  a: 20,\r\n  b: 22\r\n}; print(pasted.a + pasted.b)\x1b[201~\r")
    return terminal.read(rb"[\r\n]42[\r\n]+[ ]*> ")[1]


def complete(terminal):
    terminal.send(b"Object.construc\t")
    return terminal.read(rb"Object\.constructor", seconds=2)[1]


def interrupt(terminal):
    terminal.send(b'print("interrupt ready"); sleep(8000)\n')
    terminal.expect(rb"[\r\n]interrupt ready[\r\n]")
    # Give the shell time to enter sleep and install its interrupt handler.
    time.sleep(0.5)
    terminal.send(b"\x03")
    terminal.expect(rb"Stopping execution[^\n]*[\r\n]+[ ]*> ")
    terminal.send(b"print(43)\n")
    return terminal.read(rb"[\r\n]43[\r\n]")[1]


def password(terminal):
    terminal.send(b"passwordPrompt() === 'test'\n")
    terminal.expect(rb"Enter password(?:: ?|[\r\n])")
    terminal.send(b"test\n")
    output = terminal.expect(rb"(?:^|[\r\n])\**true[\r\n]")
    if b"test" in output:
        raise RuntimeError("password input was echoed in clear text")
    return b"****" in output


def line_by_line(terminal):
    for line in (b"const pasted = {\n", b"a: 20,\n", b"b: 22\n"):
        terminal.send(line)
        terminal.expect(rb"(?:^|[\r\n])\| ")
    terminal.send(b"}; print(pasted.a + pasted.b)\n")
    return terminal.read(rb"[\r\n]42[\r\n]")[1]


def repl_state(binary, home):
    def shell(*args, stdin=None):
        completed = subprocess.run(
            [binary, "--nodb", "--quiet", *args],
            env=environment(home), input=stdin or "", capture_output=True, text=True, check=True, timeout=10,
        )
        return completed.stdout

    shell("--eval", 'config.set("inspectDepth", 2)')
    if shell("--eval", 'config.get("inspectDepth")').strip() != "2":
        return False

    (Path(home) / ".mongoshrc.js").write_text(
        'config.set("inspectDepth", 1); print("rc-ran");\n', encoding="utf-8",
    )
    code = 'print("depth", config.get("inspectDepth"))\n'
    repl = shell(stdin=code)
    without_rc = shell("--norc", stdin=code)
    evaluation = shell("--eval", code)
    return (
        "rc-ran" in repl and "depth 1" in repl
        and "rc-ran" not in without_rc and "depth 1" in without_rc
        and "rc-ran" not in evaluation
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("shell", nargs="?", type=Path, default=DIRECTORY / "../../target/debug/mongo-sh")
    parser.add_argument("--strict", action="store_true", help="fail on known differences too")
    args = parser.parse_args()
    binary = args.shell.resolve()
    cases = [
        ("paste", paste),
        ("completion", complete),
        ("interrupt", interrupt),
        ("password masking", password),
        ("line-by-line input", line_by_line),
        ("bracketed paste", bracketed_paste),
    ]
    known = {}
    for line in (DIRECTORY / "known-differences.txt").read_text().splitlines():
        if line.startswith("terminal:"):
            key, reason = line.split(maxsplit=1)
            known[int(key.split(":")[1])] = reason

    outcomes = []
    for label, probe in cases:
        with tempfile.TemporaryDirectory() as home:
            try:
                with interactive(binary, home) as terminal:
                    outcomes.append((label, probe(terminal), None))
            except RuntimeError as error:
                outcomes.append((label, False, error))
    with tempfile.TemporaryDirectory() as home:
        outcomes.append(("rc loading and config persistence", repl_state(binary, home), None))

    failures = 0
    for index, (label, matched, error) in enumerate(outcomes, 1):
        if error is not None:
            print(f"FAIL {label}: {error}")
            failures += 1
        elif matched:
            suffix = " (known difference now matches)" if index in known and not args.strict else ""
            print(f"PASS {label}{suffix}")
        elif index in known and not args.strict:
            print(f"KNOWN {label}: {known[index]}")
        else:
            print(f"FAIL {label}")
            failures += 1
    return bool(failures)


if __name__ == "__main__":
    raise SystemExit(main())
