"""Line editing, completion, paste and interrupt probes for a shell in a terminal."""

import os
import re
import signal
import subprocess
import tempfile
import termios
import time

from pty_fixture import ANSI, spawn_terminal
from terminal_checks import PROMPT, Check, in_terminal, open_shell


COLOR_CASES = (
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


def reverse_history_search(terminal):
    terminal.send(b"var earlierInput = 41; earlierInput\n")
    terminal.expect(rb"[\r\n]41[\r\n]+[ ]*> ")
    terminal.send(b"2 + 3\n")
    terminal.expect(rb"[\r\n]5[\r\n]+[ ]*> ")
    terminal.send(b"\x12earlierInput")
    terminal.expect(rb"search[^\r\n]*earlierInput")
    terminal.send(b"\r")
    return terminal.read(rb"[\r\n]41[\r\n]+[ ]*> ")[1]


def delete_word(terminal):
    terminal.send(b"Math.max()")
    terminal.expect(rb"Math\.max\(\)")
    terminal.send(b"\x17(42, 41)\r")
    return terminal.read(rb"[\r\n]42[\r\n]+[ ]*> ")[1]


def delete_version_word(terminal):
    terminal.send(b"db.version()")
    terminal.expect(rb"db\.version\(\)")
    terminal.send(b"\x17()\r")
    return terminal.read(rb"[\r\n]['\"]?\d+\.\d+\.\d+[^\r\n]*[\r\n]+[^\r\n]+> ")[1]


def delete_character(terminal):
    terminal.send(b"print(4x2)")
    terminal.expect(rb"print\(4x2\)")
    for _ in range(3):
        terminal.send(b"\x1b[D")
        # Send cursor-motion keys separately from the delete and submit keys.
        time.sleep(0.07)
    terminal.send(b"\x04")
    terminal.expect(rb"print\(42\)")
    terminal.send(b"\r")
    return terminal.read(rb"[\r\n]42[\r\n]+[ ]*> ")[1]


def empty_prompt_eof(terminal):
    terminal.send(b"\x04")
    try:
        terminal.read(rb"[\r\n]> ", seconds=2)
    except RuntimeError as error:
        return "shell exited" in str(error)
    return False


def continuation_eof(terminal):
    terminal.send(b"const continued = {\r")
    terminal.expect(rb"(?:^|[\r\n])\| ")
    terminal.send(b"\x04")
    try:
        _, ended = terminal.read(rb"(?:[\r\n]> |SyntaxError)", seconds=0.25)
        if ended:
            return False
        terminal.send(b"value: 42}; print(continued.value)\r")
        return terminal.read(rb"[\r\n]42[\r\n]+[ ]*> ")[1]
    except RuntimeError:
        # A shell that treats Ctrl-D as final EOF can exit here.
        return False


def typing_highlight(binary, home, _uri):
    with open_shell(binary, home, color=True) as terminal:
        terminal.send(b"db.c.find({age:{$gt:25}})")
        transcript, matched = terminal.read(rb"25}}\)", raw=True)
        return matched and re.search(rb"\x1b\[33m", transcript) is not None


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


def color_settings(binary, parent, _uri):
    """Input highlighting and value coloring on a PTY and in a pipe."""
    base = [str(binary), "--nodb", "--quiet"]
    for settings, typing_color, result_color, has_title in COLOR_CASES:
        with tempfile.TemporaryDirectory(dir=parent) as home:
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
    return True


CHECKS = [
    Check("paste", in_terminal(paste)),
    Check("completion", in_terminal(complete)),
    Check("interrupt", in_terminal(interrupt)),
    Check("password masking", in_terminal(password)),
    Check("line-by-line input", in_terminal(line_by_line)),
    Check("bracketed paste", in_terminal(bracketed_paste)),
    Check("prompt redraw on resize", in_terminal(resize_prompt)),
    Check("completion runs no user code", in_terminal(passive_completion)),
    Check("interrupting an endless prompt()", in_terminal(endless_prompt)),
    Check("invalid UTF-8 input keeps the session", in_terminal(invalid_input)),
    Check("70,000 completions", in_terminal(many_completions)),
    Check("terminal restored on SIGTERM", in_terminal(terminated)),
    Check("reverse history search", in_terminal(reverse_history_search)),
    Check("Ctrl-W word deletion", in_terminal(delete_word)),
    Check("Ctrl-D during continuation", in_terminal(continuation_eof)),
    Check("Ctrl-D deletes mid-line", in_terminal(delete_character)),
    Check("Ctrl-D exits at an empty prompt", in_terminal(empty_prompt_eof)),
    Check("syntax highlighting while typing", typing_highlight),
    Check("color settings", color_settings),
    Check("completion pager interrupt", in_terminal(completion_pager), server=True),
    Check("completion after navigation", in_terminal(completion_after_navigation), server=True),
    Check("completion Escape preserves input", in_terminal(completion_escape), server=True),
    Check("Ctrl-W on db.version()", in_terminal(delete_version_word), server=True),
]
