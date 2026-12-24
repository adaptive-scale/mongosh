"""Interrupts, idle timers, prompts, .editor and database-aware completion probes."""

import os
from pathlib import Path
import re
import time

from pty_fixture import spawn_terminal
from terminal_checks import Check, environment, settle


DATABASE = f"parity_terminal_{os.getpid()}"
RC_DATABASE = "parity_from_rc"
SETUP = f"""
const target = db.getSiblingDB("{DATABASE}");
target.dropDatabase();
target.people.insertOne({{name: "a", homeAddress: {{city: "x"}}}});
"""
CLEANUP = f'db.getSiblingDB("{DATABASE}").dropDatabase()'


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


def edit_offers_the_code_at_the_prompt(terminal):
    # The setting can hold a command with arguments. This one edits without a screen.
    for line in (b"config.set('editor', \"sed -i 's/one/two/g'\")\n", b"var greet = function() { return 'one' }\n"):
        terminal.send(line)
        settle(terminal)
    terminal.send(b"edit greet\n")
    offered = settle(terminal, 1)
    if b"Opening an editor" not in offered or b"greet = function() { return 'two' }" not in offered:
        return False
    # The edited code waits for Enter.
    terminal.send(b"\n")
    settle(terminal)
    terminal.send(b"greet() + '!'\n")
    return terminal.read(rb"[\r\n]two![\r\n]")[1]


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


def session(check, *, rc=None):
    """Run a check in a wide terminal once the startup output has settled."""
    def run(binary, home, uri):
        if rc is not None:
            Path(home, ".mongoshrc.js").write_text(rc, encoding="utf-8")
        if uri is not None:
            base, _, options = uri.partition("?")
            uri = f"{base.rstrip('/')}/{DATABASE}?{options}"
        with spawn_terminal([binary, uri or "--nodb", "--quiet"], environment(home), size=(60, 160)) as terminal:
            terminal.startup = terminal.expect(rb"> \r?$", seconds=20) + settle(terminal)
            return check(terminal)
    return run


CHECKS = [
    Check("interrupt skips user handlers", session(interrupt_skips_user_handlers)),
    Check("interrupt stops a pending promise", session(interrupt_stops_a_pending_promise)),
    Check("interrupt clears a typed line", session(interrupt_with_text_only_clears_the_line)),
    Check("timers at an idle prompt", session(timers_run_at_an_idle_prompt)),
    Check("timer errors at an idle prompt", session(timer_errors_appear_at_an_idle_prompt)),
    Check("async prompt", session(async_prompt_is_awaited)),
    Check("non-string prompt", session(non_string_prompt_falls_back)),
    Check("editor mode", session(editor_mode_evaluates_a_block)),
    Check("edit command", session(edit_offers_the_code_at_the_prompt)),
    Check("rc syntax error", session(rc_syntax_error_is_reported, rc="let let")),
    Check("rc shell command", session(rc_runs_shell_commands, rc=f"use {RC_DATABASE}\n"), server=True),
    Check("complete a stage", session(completes(b"db.people.aggregate([{ $ma", b"$match")), server=True),
    Check("complete an accumulator",
          session(completes(b"db.people.aggregate([{ $group: { _id: null, t: { $su", b"$sum")), server=True),
    Check("complete a sampled field", session(completes(b"db.people.find({ homeA", b"homeAddress")), server=True),
    Check("complete a sibling collection",
          session(completes(f"db.getSiblingDB('{DATABASE}').peo".encode(), b"people")), server=True),
    Check("complete an option", session(completes(b"db.createCollection('x', { cap", b"capped")), server=True),
]
