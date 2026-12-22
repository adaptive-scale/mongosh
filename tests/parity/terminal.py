#!/usr/bin/env python3
"""Run the opt-in terminal parity checks against a local shell binary.

Usage: python3 tests/parity/terminal.py [path/to/shell] [--strict] [--uri URI]
"""

import argparse
from contextlib import contextmanager
import os
from pathlib import Path
import re
import signal
import subprocess
import tempfile
import termios
import time


from pty_fixture import spawn_terminal


DIRECTORY = Path(__file__).resolve().parent
PROMPT = rb"(?:^|[\r\n])[ ]*> "


def environment(home):
    return {**os.environ, "HOME": home, "TERM": "xterm", "NO_COLOR": "1"}


@contextmanager
def interactive(binary, home, uri=None):
    with spawn_terminal([binary, uri or "--nodb", "--quiet"], environment(home), size=(24, 120)) as terminal:
        if uri is None:
            terminal.expect(PROMPT)
        else:
            terminal.expect(rb"(?:^|[\r\n])[^\r\n]*> ", seconds=20)
        yield terminal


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
    terminal.expect(rb"Object\.constructor", seconds=2)
    terminal.send(b" === Function\n")
    return terminal.read(rb"[\r\n]true[\r\n]")[1]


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
    # The prompt may be printed just before the shell disables terminal echo.
    deadline = time.monotonic() + 2
    while termios.tcgetattr(terminal.fd)[3] & termios.ECHO:
        if time.monotonic() >= deadline:
            raise RuntimeError("password prompt did not disable terminal echo")
        time.sleep(0.01)
    terminal.send(b"test\n")
    output = terminal.expect(rb"(?:^|[\r\n])\**true[\r\n]+[ ]*> ")
    if b"test" in output:
        raise RuntimeError("password input was echoed in clear text")
    terminal.send(b"print(42)\n")
    return b"****" in output and terminal.read(rb"[\r\n]42[\r\n]")[1]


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


def history_recall(terminal):
    terminal.send(b"6 * 7\n")
    terminal.expect(rb"[\r\n]42[\r\n]+[ ]*> ")
    # This fixture value is deliberately entered in a sensitive command.
    secret = b"fixture-history-secret"
    terminal.send(b'db.auth("wave-user", "' + secret + b'")\n')
    terminal.expect(rb"(?:Error|not defined)[^\n]*[\r\n]+[ ]*> ")
    terminal.send(b"\x1b[A\n")
    recalled = terminal.read(rb"[\r\n]42[\r\n]+[ ]*> ")[1]
    terminal.send(b"print(JSON.stringify(history()))\n")
    terminal.expect(rb'[\r\n]\["6 \* 7"\][\r\n]+[ ]*> ')
    terminal.send(b'config.set("historyLength", 0)\n')
    terminal.expect(rb"has been changed[\r\n]+[ ]*> ")
    terminal.send(b"91\n")
    terminal.expect(rb"[\r\n]91[\r\n]+[ ]*> ")
    terminal.send(b"print(history().includes('91'))\n")
    terminal.expect(rb"[\r\n]false[\r\n]+[ ]*> ")
    histories = terminal.home.rglob("*history*")
    content = b"\n".join(path.read_bytes() for path in histories if path.is_file())
    return recalled and b"6 * 7" in content and secret not in content


def redacted_history(terminal):
    prompt = rb"[\r\n]+[ ]*> "
    terminal.send(b'config.set("redactHistory", "remove-redact")\n')
    terminal.expect(rb"has been changed" + prompt)
    terminal.send(b'"jane.doe@example.com 10.20.30.40".length\n')
    terminal.expect(rb"[\r\n]32" + prompt)
    terminal.send(b"db.auth('jane', 'fixture-history-secret')\n")
    terminal.expect(rb"(?:Error|not defined)[^\n]*" + prompt)
    terminal.send(b"print(history()[1])\n")
    recalled = terminal.read(rb'[\r\n]"<email> <ip address>".length' + prompt)[1]
    histories = terminal.home.rglob("*history*")
    content = b"\n".join(path.read_bytes() for path in histories if path.is_file())
    return recalled and b"<ip address>" in content and not any(
        private in content for private in (b"jane", b"10.20.30.40", b"fixture-history-secret"))


def alive(terminal):
    terminal.send(b"print(40 + 3)\n")
    return terminal.read(rb"[\r\n]43[\r\n]")[1]


def passive_completion(terminal):
    terminal.send(
        b"var ran = 0, plain = {nested: {found: 1}, get trap() { ran++; for (;;); }}, "
        b"proxy = new Proxy(plain, {get() { ran++; for (;;); }, ownKeys() { ran++; for (;;); }})\n"
    )
    terminal.expect(PROMPT)
    for source, pattern in [(b"plain.nested.fou\t", rb"nested\.found"), (b"plain.trap.\t", rb"trap\."),
                            (b"proxy.nested.fou\t", rb"nested\.found")]:
        terminal.send(source)
        terminal.expect(pattern)
        terminal.send(b"\x03")
        terminal.expect(PROMPT)
    terminal.send(b"print('ran', ran)\n")
    return terminal.read(rb"[\r\n]ran 0[\r\n]")[1]


def endless_prompt(terminal):
    terminal.send(b"let calls = 0; prompt = () => { if (calls++ === 0) { print('waiting'); for (;;); } return '> '; }; 0\n")
    terminal.expect(rb"[\r\n]waiting[\r\n]")
    terminal.send(b"\x03")
    terminal.expect(PROMPT)
    return alive(terminal)


def invalid_input(terminal):
    terminal.send(b"print('a\xffb'.length)\n")
    terminal.expect(rb"[\r\n]3[\r\n]+[ ]*> ")
    return alive(terminal)


def many_completions(terminal):
    terminal.send(b"var big = {}; for (let i = 0; i < 70000; i++) big['k' + i] = 1; 1\n")
    terminal.expect(rb"[\r\n]1[\r\n]+[ ]*> ", seconds=20)
    terminal.send(b"big.\t\t")
    terminal.expect(rb"700\d\d possibilities", seconds=20)
    terminal.send(b"y")
    terminal.expect(rb"--More--", seconds=20)
    terminal.send(b"\x03")
    terminal.expect(PROMPT)
    return alive(terminal)


def terminated(terminal):
    raw = termios.tcgetattr(terminal.fd)[3]
    os.kill(terminal.pid, signal.SIGTERM)
    status = terminal.wait(seconds=5)
    restored = termios.tcgetattr(terminal.fd)[3]
    flags = termios.ECHO | termios.ICANON
    return raw & flags == 0 and restored & flags == flags and status == -signal.SIGTERM


def completion_pager(terminal):
    terminal.resize(5, 80)
    terminal.send(b"db.")
    terminal.expect(rb"db\.")
    terminal.send(b"\t")
    # Readline's first Tab may only arm the completion menu.
    _, paged = terminal.read(rb"--More--", seconds=1)
    if not paged:
        terminal.send(b"\t")
        _, paged = terminal.read(rb"--More--", seconds=2)
    if not paged:
        raise RuntimeError("completion list did not open a pager")
    terminal.send(b"\x03")
    _, prompt = terminal.read(rb"(?:^|[\r\n])[^\r\n]*> \r?$", seconds=2)
    if not prompt:
        return False
    terminal.send(b"print(43)\n")
    return terminal.read(rb"[\r\n]43[\r\n]")[1]


def completion_after_navigation(terminal):
    terminal.resize(24, 80)
    terminal.send(b"db.")
    terminal.expect(rb"db\.")
    terminal.send(b"\t")
    _, completed = terminal.read(rb"--More--|db\.version", seconds=1)
    if not completed:
        terminal.send(b"\t")
        terminal.expect(rb"--More--|db\.version")
    for key in [b"\x1b[B", b"\x1b[A", b"\x1b[B"]:
        terminal.send(key)
        time.sleep(0.07)
    terminal.send(b"\n")
    terminal.expect(rb"[\r\n]\| ")
    # Escape and Ctrl-C can arrive in the same terminal read.
    terminal.send(b"\x1b\x03")
    _, prompt = terminal.read(rb"(?:^|[\r\n])[^\r\n]*> \r?$", seconds=2)
    if not prompt:
        return False
    terminal.send(b"print(44)\n")
    return terminal.read(rb"[\r\n]44[\r\n]")[1]


def completion_escape(terminal):
    terminal.resize(5, 80)
    terminal.send(b"db.")
    terminal.expect(rb"db\.")
    terminal.send(b"\t\t")
    terminal.expect(rb"--More--")
    terminal.send(b"\x1b")
    terminal.expect(rb"> db\.")
    terminal.send(b"getName().length > 0\n")
    return terminal.read(rb"[\r\n]true[\r\n]")[1]


def resize_prompt(terminal):
    terminal.resize(24, 40)
    _, redrawn = terminal.read(PROMPT, seconds=2)
    terminal.send(b"print(4")
    terminal.expect(rb"print\(4")
    terminal.resize(24, 60)
    _, input_redrawn = terminal.read(rb"(?:^|[\r\n]) *> print\(4", seconds=2)
    terminal.send(b"4)\n")
    terminal.expect(rb"[\r\n]44[\r\n]+[ ]*> ")
    return redrawn and input_redrawn


def error_headline(binary, home):
    # Capture the exact 2.14.4 output without writing control bytes to the terminal.
    code = (
        'const message = String.fromCharCode(0,7,9,10,13,27,31,127,128,133,155,160); '
        'const error = new Error(message); error.name = "Odd"+String.fromCharCode(27); '
        'error.codeName = "Code"+String.fromCharCode(7); '
    )
    headline = (
        b"\rOdd\\x1B[Code\\x07]: \\x00\\x07\t\n\\x0D\\x1B\\x1F\\x7F"
        b"\\x80\\x85\\x9B\xc2\xa0\n"
    )
    original = b"Odd\x1b: \x00\x07\t\n\r\x1b\x1f\x7f\xc2\x80\xc2\x85\xc2\x9b\xc2\xa0\n"

    def run(*args, input=b""):
        result = subprocess.run(
            [binary, "--nodb", "--quiet", *args], input=input, env=environment(home),
            capture_output=True, timeout=10,
        )
        return result.returncode, result.stdout, result.stderr

    returned = run("--eval", code + 'print(error.message === message); error')
    repl = run(input=(code + "throw error\nerror\nerror.message === message\n").encode())
    script = Path(home) / "throw-headline.js"
    script.write_text(code + "throw error\n", encoding="utf-8")
    return (
        returned == (0, b"true\n" + headline, b"")
        and repl == (0, b"> Uncaught:\n" + headline + b"> " + headline + b"> true\n> ", b"")
        and run("--eval", code + "throw error") == (1, b"", original)
        and run("--file", str(script)) == (1, b"", original)
    )


def cli_arguments(binary, home):
    options = [
        ("explicit quiet=false banner", ["--quiet=false"], 0, rb"Using (?:Mongosh|mongo-sh):"),
        ("legacy -uri option rejection", ["--quiet", "-uri", "mongodb://127.0.0.1:1"], 1,
         rb"unrecognized option: -uri\b"),
        ("bare dash rejection", ["--quiet", "-"], 1, rb"unrecognized option: -\r?\n"),
        ("dash script filename", ["--quiet", "--file", "-"], 1, rb"open '/[^']*-'"),
    ]
    for label, args, status, pattern in options:
        # Feed stdin to verify that "-" never runs it as a script.
        evaluation = [] if "--file" in args else ["--eval", 'print("ran")']
        result = subprocess.run(
            [binary, "--nodb", *evaluation, *args], env=environment(home), input=b"print(99)\n",
            capture_output=True, timeout=10,
        )
        matched = (
            result.returncode == status
            and re.search(pattern, result.stdout + result.stderr) is not None
            and b"99" not in result.stdout.splitlines()
        )
        if status == 0:
            matched = matched and b"ran" in result.stdout.splitlines()
        yield label, matched, None


def locale_environment(binary, home):
    env = {**environment(home), "LC_ALL": "", "LC_MESSAGES": "", "LANG": "de_DE.UTF-8"}
    result = subprocess.run(
        [binary, "--nodb", "--quiet", "--locale", "fr_FR", "--eval",
         "print(Intl.NumberFormat().resolvedOptions().locale, (1234567.891).toLocaleString())"],
        env=env, capture_output=True, timeout=10,
    )
    return result.returncode == 0 and result.stdout == b"de-DE 1.234.567,891\n"


def terminal_outcome(binary, label, probe, uri=None):
    with tempfile.TemporaryDirectory() as home:
        try:
            with interactive(binary, home, uri) as terminal:
                return label, probe(terminal), None
        except RuntimeError as error:
            return label, False, error


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("shell", nargs="?", type=Path, default=DIRECTORY / "../../target/debug/mongo-sh")
    parser.add_argument("--strict", action="store_true", help="fail on known differences too")
    parser.add_argument("--uri", help="enable the database completion pager case against this server")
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

    outcomes = [terminal_outcome(binary, label, probe) for label, probe in cases]
    with tempfile.TemporaryDirectory() as home:
        outcomes.append(("rc loading and config persistence", repl_state(binary, home), None))
    outcomes.append(terminal_outcome(binary, "history recall and redaction", history_recall))
    with tempfile.TemporaryDirectory() as home:
        outcomes.append(("error headline escaping", error_headline(binary, home), None))
    with tempfile.TemporaryDirectory() as home:
        outcomes.extend(cli_arguments(binary, home))
    outcomes.append(terminal_outcome(binary, "prompt redraw on resize", resize_prompt))
    if args.uri:
        outcomes.append(terminal_outcome(binary, "completion pager interrupt", completion_pager, args.uri))
    with tempfile.TemporaryDirectory() as home:
        outcomes.append(("LANG and --locale", locale_environment(binary, home), None))
    if args.uri:
        outcomes.append(terminal_outcome(binary, "completion after navigation", completion_after_navigation, args.uri))
        outcomes.append(terminal_outcome(binary, "completion Escape preserves input", completion_escape, args.uri))
    for label, probe in [
        ("private values redacted from history", redacted_history),
        ("completion runs no user code", passive_completion),
        ("interrupting an endless prompt()", endless_prompt),
        ("invalid UTF-8 input keeps the session", invalid_input),
        ("70,000 completions", many_completions),
        ("terminal restored on SIGTERM", terminated),
    ]:
        outcomes.append(terminal_outcome(binary, label, probe))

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
