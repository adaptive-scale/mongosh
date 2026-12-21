#!/usr/bin/env python3
"""Check Wave 4 terminal, startup, and environment parity with mongosh 2.14.4.

Usage: python3 tests/parity/terminal_wave4.py [path/to/shell] [--strict]
"""

import argparse
from contextlib import contextmanager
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

from terminal import DIRECTORY, PROMPT, Terminal, environment


CONFIG_PATHS = (".mongodb/mongosh/config", ".mongodb/mongo-sh/config.json")
KNOWN_DIFFERENCES = {
    "Ctrl-D during continuation": "Ctrl-D terminates an unfinished input buffer",
    "syntax highlighting while typing": "typed JavaScript tokens are echoed without syntax highlighting",
    "rc directory diagnostic": "a directory at the rc path is silently skipped",
    "config write warning": "a blocked config write produces no warning",
    "unknown config keys": "config.get ignores keys outside the supported settings",
    "exit from startup script": "the process global is unavailable in the startup script",
}


@contextmanager
def startup_terminal(binary, home, *, prompt=PROMPT, color=False):
    # The prompt and typing probes need a custom startup prompt or a color-enabled PTY.
    pid, fd = pty.fork()
    if pid == 0:
        fcntl.ioctl(0, termios.TIOCSWINSZ, struct.pack("HHHH", 24, 120, 0, 0))
        env = environment(home)
        if color:
            env.pop("NO_COLOR", None)
            env["FORCE_COLOR"] = "1"
        os.execve(binary, [binary, "--nodb", "--quiet"], env)
    try:
        terminal = Terminal(fd, home)
        terminal.expect(prompt, seconds=20)
        yield terminal
    finally:
        try:
            os.kill(pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        os.close(fd)
        os.waitpid(pid, 0)


def reverse_history_search(terminal):
    terminal.send(b"var wave4Search = 41; wave4Search\n")
    terminal.expect(rb"[\r\n]41[\r\n]+[ ]*> ")
    terminal.send(b"2 + 3\n")
    terminal.expect(rb"[\r\n]5[\r\n]+[ ]*> ")
    terminal.send(b"\x12wave4Search")
    terminal.expect(rb"search[^\r\n]*wave4Search")
    terminal.send(b"\r")
    return terminal.read(rb"[\r\n]41[\r\n]+[ ]*> ")[1]


def delete_word(terminal):
    terminal.send(b"Math.max()")
    terminal.expect(rb"Math\.max\(\)")
    terminal.send(b"\x17(41, 42)\r")
    return terminal.read(rb"[\r\n]42[\r\n]+[ ]*> ")[1]


def continuation_eof(terminal):
    terminal.send(b"const wave4EOF = {\r")
    terminal.expect(rb"(?:^|[\r\n])\| ")
    terminal.send(b"\x04")
    try:
        _, ended = terminal.read(rb"(?:[\r\n]> |SyntaxError)", seconds=0.25)
        if ended:
            return False
        terminal.send(b"value: 42}; print(wave4EOF.value)\r")
        return terminal.read(rb"[\r\n]42[\r\n]+[ ]*> ")[1]
    except RuntimeError:
        # A shell that treats Ctrl-D as final EOF can exit here.
        return False


def typing_highlight(binary, home):
    with startup_terminal(binary, home, color=True) as terminal:
        terminal.send(b"db.c.find({age:{$gt:25}})")
        deadline = time.monotonic() + 4
        transcript = bytearray()
        while b"}})" not in transcript:
            remaining = deadline - time.monotonic()
            if remaining <= 0 or not select.select([terminal.fd], [], [], remaining)[0]:
                return False
            transcript.extend(os.read(terminal.fd, 8192))
        return re.search(rb"\x1b\[33m", transcript) is not None


def custom_prompt(binary, home):
    for code, prompt in [
        ("prompt = function () { return 'FUNC>'; };", b"FUNC>"),
        ("prompt = 'TEXT>'", b"TEXT>"),
    ]:
        (Path(home) / ".mongoshrc.js").write_text(code + "\n", encoding="utf-8")
        with startup_terminal(binary, home, prompt=prompt) as terminal:
            terminal.send(b"20 + 22\r")
            if not terminal.read(rb"[\r\n]42[\r\n]+" + prompt)[1]:
                return False
    return True


def rc_directory(binary, home):
    (Path(home) / ".mongoshrc.js").mkdir()
    result = subprocess.run(
        [binary, "--nodb", "--quiet"], env=environment(home), input=b"print(42)\nexit\n",
        capture_output=True, timeout=25,
    )
    return result.returncode == 0 and b"EISDIR" in result.stdout + result.stderr and b"42" in result.stdout


def config_write_failure(binary, home):
    # Block writes at either shell's config location without relying on file permissions.
    for path in CONFIG_PATHS:
        (Path(home) / path).mkdir(parents=True)
    result = subprocess.run(
        [binary, "--nodb", "--quiet", "--eval",
         'config.set("inspectDepth", 2); print("depth", config.get("inspectDepth"))'],
        env=environment(home), capture_output=True, timeout=25,
    )
    return result.returncode == 0 and b"depth 2" in result.stdout and (
        b"Warning: Could not access file" in result.stdout + result.stderr
    )


def config_unknown_key(binary, home):
    for path in CONFIG_PATHS:
        config = Path(home) / path
        config.parent.mkdir(parents=True)
        config.write_text('{"enableTelemetry": false, "wave4Unknown": 7}', encoding="utf-8")
    result = subprocess.run(
        [binary, "--nodb", "--quiet", "--eval",
         'print(config.get("wave4Unknown")); config.set("inspectDepth", 2)'],
        env=environment(home), capture_output=True, timeout=25,
    )
    return result.returncode == 0 and b"7" in result.stdout.splitlines()


def rc_process_exit(binary, home):
    (Path(home) / ".mongoshrc.js").write_text('print("rc started"); process.exit(3);\n', encoding="utf-8")
    result = subprocess.run(
        [binary, "--nodb", "--quiet"], env=environment(home), input=b"print(42)\nexit\n",
        capture_output=True, timeout=25,
    )
    return result.returncode == 3 and b"rc started" in result.stdout and b"42" not in result.stdout


def fractional_timezone(binary, home):
    result = subprocess.run(
        [binary, "--nodb", "--quiet", "--eval",
         'print(ISODate("2024-06-15T12:00:00").toISOString()); '
         'const local = new Date("2024-06-15T12:00:00"); '
         'print(local.toISOString(), local.getTimezoneOffset());'],
        env={**environment(home), "TZ": "Asia/Kathmandu"}, capture_output=True, timeout=25,
    )
    return result.returncode == 0 and result.stdout.splitlines() == [
        b"2024-06-15T12:00:00.000Z",
        b"2024-06-15T06:15:00.000Z -345",
    ]


def wave4_terminal_outcomes(binary):
    def run_in_terminal(probe):
        def run(binary, home):
            with startup_terminal(binary, home) as terminal:
                return probe(terminal)
        return run

    for label, probe in [
        ("reverse history search", run_in_terminal(reverse_history_search)),
        ("Ctrl-W word deletion", run_in_terminal(delete_word)),
        ("Ctrl-D during continuation", run_in_terminal(continuation_eof)),
        ("syntax highlighting while typing", typing_highlight),
        ("custom prompt", custom_prompt),
        ("rc directory diagnostic", rc_directory),
        ("config write warning", config_write_failure),
        ("fractional timezone parsing", fractional_timezone),
        ("unknown config keys", config_unknown_key),
        ("exit from startup script", rc_process_exit),
    ]:
        with tempfile.TemporaryDirectory() as home:
            try:
                yield label, probe(binary, home), None
            except (RuntimeError, subprocess.TimeoutExpired) as error:
                yield label, False, error


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("shell", nargs="?", type=Path, default=DIRECTORY / "../../target/debug/mongo-sh")
    parser.add_argument("--strict", action="store_true", help="fail on known differences too")
    args = parser.parse_args()
    binary = args.shell.resolve()
    failures = 0
    for label, matched, error in wave4_terminal_outcomes(binary):
        reason = KNOWN_DIFFERENCES.get(label)
        if error is not None:
            print(f"FAIL {label}: {error}")
            failures += 1
        elif matched:
            suffix = " (known difference now matches)" if reason and not args.strict else ""
            print(f"PASS {label}{suffix}")
        elif reason and not args.strict:
            print(f"KNOWN {label}: {reason}")
        else:
            print(f"FAIL {label}")
            failures += 1
    return bool(failures)


if __name__ == "__main__":
    raise SystemExit(main())
