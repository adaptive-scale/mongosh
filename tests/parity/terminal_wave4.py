#!/usr/bin/env python3
"""Check Wave 4 terminal, startup, and environment parity with mongosh 2.14.4.

Usage: python3 tests/parity/terminal_wave4.py [path/to/shell] [--strict] [--uri URI]
"""

import argparse
from contextlib import contextmanager
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import time

from pty_fixture import spawn_terminal
from terminal import DIRECTORY, PROMPT, environment


CONFIG_PATHS = (".mongodb/mongosh/config", ".mongodb/mongo-sh/config.json")
HISTORY_PATHS = (".mongodb/mongosh/mongosh_repl_history", ".mongodb/mongo-sh/repl_history")
KNOWN_DIFFERENCES = {}


@contextmanager
def startup_terminal(binary, home, *, prompt=PROMPT, color=False, uri=None):
    env = environment(home)
    if color:
        env.pop("NO_COLOR", None)
        env["FORCE_COLOR"] = "1"
    with spawn_terminal([binary, uri or "--nodb", "--quiet"], env, size=(24, 120)) as terminal:
        terminal.expect(prompt, seconds=20)
        yield terminal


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
    terminal.send(b"\x17(42, 41)\r")
    return terminal.read(rb"[\r\n]42[\r\n]+[ ]*> ")[1]


def delete_version_word(binary, home, uri):
    prompt = rb"(?:^|[\r\n])[^\r\n]*> "
    with startup_terminal(binary, home, prompt=prompt, uri=uri) as terminal:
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
        transcript, matched = terminal.read(rb"25}}\)", raw=True)
        return matched and re.search(rb"\x1b\[33m", transcript) is not None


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
    return blocked_config(binary, home, 6)


def eval_config(binary, home, code):
    return subprocess.run(
        [binary, "--nodb", "--quiet", "--eval", code], env=environment(home), capture_output=True, timeout=25,
    )


def blocked_config(binary, home, saved_depth):
    result = eval_config(binary, home, 'config.set("inspectDepth", 2); print("depth", config.get("inspectDepth"))')
    relaunched = eval_config(binary, home, 'print("depth", config.get("inspectDepth"))')
    return (result.returncode == relaunched.returncode == 0
            and b"depth 2" in result.stdout.splitlines()
            and b"Warning: Could not access file" in result.stdout + result.stderr
            and f"depth {saved_depth}".encode() in relaunched.stdout.splitlines())


def readonly_home(binary, home):
    base = Path(home)
    if os.geteuid() == 0:
        # A file blocks directory creation even when the runner can bypass mode bits.
        (base / ".mongodb").touch()
    else:
        base.chmod(0o555)
    try:
        return blocked_config(binary, home, 6)
    finally:
        base.chmod(0o755)


def readonly_config(binary, home):
    if os.geteuid() == 0:
        return config_write_failure(binary, home)
    contents = '{"enableTelemetry": false, "inspectDepth": 1}'
    for path in CONFIG_PATHS:
        config = Path(home) / path
        config.parent.mkdir(parents=True)
        config.write_text(contents, encoding="utf-8")
        config.chmod(0o444)
    return blocked_config(binary, home, 1) and all((Path(home) / path).read_text() == contents for path in CONFIG_PATHS)


def history_directory(binary, home):
    for path in HISTORY_PATHS:
        (Path(home) / path).mkdir(parents=True)
    result = subprocess.run(
        [binary, "--nodb", "--quiet"], env=environment(home), input=b"print(42)\n",
        capture_output=True, timeout=25,
    )
    if (result.returncode or b"Error: Could not open history file." not in result.stdout + result.stderr
            or b"history will not be persisted" not in result.stdout + result.stderr or b"42" not in result.stdout):
        return False
    with startup_terminal(binary, home) as terminal:
        terminal.send(b"print(42)\r")
        terminal.expect(rb"[\r\n]42[\r\n]+[ ]*> ")
        terminal.send(b"print(history().includes('print(42)'))\r")
        terminal.expect(rb"[\r\n]true[\r\n]+[ ]*> ")
    with startup_terminal(binary, home) as terminal:
        terminal.send(b"print(history().includes('print(42)'))\r")
        return terminal.read(rb"[\r\n]false[\r\n]+[ ]*> ")[1]


def non_regular_state_paths(binary, home):
    base = Path(home) / ".mongodb" / "mongo-sh"
    base.mkdir(parents=True)
    state_pipe = base / "state.pipe"
    os.mkfifo(state_pipe)
    config = base / "config.json"
    history = base / "repl_history"
    config.symlink_to(state_pipe)
    os.mkfifo(history)
    if not blocked_config(binary, home, 6):
        return False
    warning_and_prompt = rb"REPL session history will not be persisted\.[\r\n]+[ ]*> "
    with startup_terminal(binary, home, prompt=warning_and_prompt) as terminal:
        terminal.send(b"print(4242)\r")
        terminal.expect(rb"[\r\n]4242[\r\n]+[ ]*> ")
    if not config.is_symlink() or not state_pipe.is_fifo() or not history.is_fifo():
        return False

    # A symlink pointing to an ordinary file is still usable.
    config.unlink()
    target = base / "config-target.json"
    target.write_text('{"inspectDepth": 3}', encoding="utf-8")
    config.symlink_to(target)
    result = eval_config(binary, home, 'print(config.get("inspectDepth")); config.set("inspectDepth", 2)')
    return (result.returncode == 0 and b"3" in result.stdout.splitlines()
            and config.is_symlink() and json.loads(target.read_text(encoding="utf-8"))["inspectDepth"] == 2)


def concurrent_history(binary, home):
    history = Path(home) / ".mongodb" / "mongo-sh" / "repl_history"
    commands = []
    with startup_terminal(binary, home) as first, startup_terminal(binary, home) as second:
        for offset in range(4):
            entries = [(first, 4100 + offset), (second, 4200 + offset)]
            for terminal, value in entries:
                command = f"print({value})"
                commands.append(command)
                terminal.send(command.encode() + b"\r")
            for terminal, value in entries:
                terminal.expect(rb"[\r\n]" + str(value).encode() + rb"[\r\n]+[ ]*> ")
    version, *entries = history.read_text(encoding="utf-8").splitlines()
    if version != "#V2" or sorted(entries) != sorted(commands) or history.stat().st_mode & 0o077:
        return False
    with startup_terminal(binary, home) as relaunched:
        relaunched.send(b"print(JSON.stringify(history()))\r")
        # history() excludes the current input, which was recorded before evaluation.
        return relaunched.read(re.escape(json.dumps(entries, separators=(",", ":")).encode()))[1]


def discard_state_with_null_device(binary, home):
    base = Path(home) / ".mongodb" / "mongo-sh"
    base.mkdir(parents=True)
    config = base / "config.json"
    history = base / "repl_history"
    for path in (config, history):
        path.symlink_to(os.devnull)
    changed = eval_config(binary, home, 'config.set("inspectDepth", 2); print(config.get("inspectDepth"))')
    relaunched = eval_config(binary, home, 'print(config.get("inspectDepth"))')
    if changed.returncode or relaunched.returncode or changed.stdout != b"2\n" or relaunched.stdout != b"6\n":
        return False
    with spawn_terminal([binary, "--nodb", "--quiet"], environment(home), size=(24, 120)) as terminal:
        output = terminal.expect(PROMPT)
        terminal.send(b"print(4242)\r")
        output += terminal.expect(rb"[\r\n]4242[\r\n]+[ ]*> ")
    return b"will not be persisted" not in output and config.is_symlink() and history.is_symlink()


def lossy_state_read(binary, home):
    base = Path(home) / ".mongodb" / "mongo-sh"
    base.mkdir(parents=True)
    (base / "config.json").write_bytes(b'{"inspectDepth": 3, "unknown": "caf\xe9"}')
    history = base / "repl_history"
    history.write_bytes(b"#V2\nprint('before')\nprint('caf\xe9')\nprint('after')\n")
    result = eval_config(binary, home, 'print(config.get("inspectDepth"))')
    if result.returncode or result.stdout != b"3\n":
        return False
    with startup_terminal(binary, home) as terminal:
        terminal.send(b"\x1b[A")
        terminal.expect(rb"print\('after'\)")
        terminal.send(b"\r")
        terminal.expect(rb"[\r\n]after[\r\n]+[ ]*> ")
        terminal.send(b"print('kept')\r")
        terminal.expect(rb"[\r\n]kept[\r\n]+[ ]*> ")
    contents = history.read_text(encoding="utf-8")
    return contents == "#V2\nprint('before')\nprint('caf\ufffd')\nprint('after')\nprint('kept')\n"


def private_history_symlink(binary, home):
    base = Path(home) / ".mongodb" / "mongo-sh"
    base.mkdir(parents=True)
    target = base / "history-target"
    target.write_text("#V2\n", encoding="utf-8")
    target.chmod(0o644)
    history = base / "repl_history"
    history.symlink_to(target)
    with startup_terminal(binary, home) as terminal:
        terminal.send(b"print(4242)\r")
        terminal.expect(rb"[\r\n]4242[\r\n]+[ ]*> ")
    return (history.is_symlink() and (target.stat().st_mode & 0o777) == 0o600
            and target.read_text(encoding="utf-8") == "#V2\nprint(4242)\n")


def config_unknown_key(binary, home):
    for path in CONFIG_PATHS:
        config = Path(home) / path
        config.parent.mkdir(parents=True)
        config.write_text(
            '{"enableTelemetry": false, "wave4Unknown": {"value": 7}, "__proto__": {"custom": true}}', encoding="utf-8",
        )
    result = eval_config(
        binary, home,
        'print(config.get("wave4Unknown").value); print(config.set("wave4Unknown", 8)); config.set("inspectDepth", 2)',
    )
    relaunched = eval_config(
        binary, home,
        'print(config.get("wave4Unknown").value, config.get("inspectDepth"), config.get("__proto__").custom)',
    )
    configs = [json.loads((Path(home) / path).read_text(encoding="utf-8")) for path in CONFIG_PATHS]
    return (result.returncode == relaunched.returncode == 0
            and b"7" in result.stdout.splitlines()
            and b'Option "wave4Unknown" is not available in this environment' in result.stdout
            and b"7 2 true" in relaunched.stdout.splitlines()
            and any(config.get("inspectDepth") == 2 and config.get("wave4Unknown") == {"value": 7}
                    and config.get("__proto__") == {"custom": True} for config in configs))


def rc_process_exit(binary, home):
    (Path(home) / ".mongoshrc.js").write_text('print("rc started"); process.exit(3);\n', encoding="utf-8")
    result = subprocess.run(
        [binary, "--nodb", "--quiet"], env=environment(home), input=b"print(42)\nexit\n",
        capture_output=True, timeout=25,
    )
    return result.returncode == 3 and b"rc started" in result.stdout and b"42" not in result.stdout


def import_reference_settings_and_history(binary, home):
    source = Path(home) / ".mongodb" / "mongosh"
    source.mkdir(parents=True)
    reference_config = {"inspectDepth": 2, "historyLength": 4, "enableTelemetry": True, "unknown": 456}
    config = source / "config"
    config.write_text(json.dumps(reference_config), encoding="utf-8")
    history = source / "mongosh_repl_history"
    reference_history = (
        "print('import-newest')\n"
        "db.auth('test-user', 'do-not-copy')\n"
        "'mongodb://test-user:embedded-password@example.test/'\n"
        "print('import-oldest')\n"
    )
    history.write_text(reference_history, encoding="utf-8")
    with startup_terminal(binary, home) as terminal:
        terminal.send(b"\x1b[A")
        terminal.expect(rb"print\('import-newest'\)")
        terminal.send(b"\r")
        terminal.expect(rb"[\r\n]import-newest[\r\n]+[ ]*> ")
        terminal.send(b"print(JSON.stringify(history()))\r")
        terminal.expect(rb"""\["print\('import-oldest'\)","print\('import-newest'\)"\][\r\n]""")
        terminal.send(b"print(config.get('inspectDepth'), config.get('enableTelemetry'), typeof config.get('unknown'))\r")
        terminal.expect(rb"[\r\n]2 false undefined[\r\n]")
        terminal.send(b"config.set('inspectDepth', 3)\r")
        terminal.expect(rb"has been changed")
    imported = (Path(home) / ".mongodb/mongo-sh/repl_history").read_text(encoding="utf-8")
    assert "do-not-copy" not in imported and "embedded-password" not in imported
    assert history.read_text(encoding="utf-8") == reference_history
    assert json.loads(config.read_text(encoding="utf-8")) == reference_config
    history.write_text("'import-later'\n", encoding="utf-8")
    with startup_terminal(binary, home) as terminal:
        terminal.send(b"""print(config.get('inspectDepth'), history().includes("'import-later'"))\r""")
        return terminal.read(rb"[\r\n]3 false[\r\n]")[1]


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


def wave4_terminal_outcomes(binary, uri=None):
    def run_in_terminal(probe):
        def run(binary, home):
            with startup_terminal(binary, home) as terminal:
                return probe(terminal)
        return run

    probes = [
        ("reverse history search", run_in_terminal(reverse_history_search)),
        ("Ctrl-W word deletion", run_in_terminal(delete_word)),
        ("Ctrl-D during continuation", run_in_terminal(continuation_eof)),
        ("Ctrl-D deletes mid-line", run_in_terminal(delete_character)),
        ("Ctrl-D exits at an empty prompt", run_in_terminal(empty_prompt_eof)),
        ("syntax highlighting while typing", typing_highlight),
        ("custom prompt", custom_prompt),
        ("rc directory diagnostic", rc_directory),
        ("config write warning", config_write_failure),
        ("read-only config", readonly_config),
        ("unwritable HOME", readonly_home),
        ("history directory diagnostic", history_directory),
        ("named pipes in state paths", non_regular_state_paths),
        ("concurrent terminal history", concurrent_history),
        ("state paths redirected to null device", discard_state_with_null_device),
        ("invalid UTF-8 in settings and terminal history", lossy_state_read),
        ("private history through a symlink", private_history_symlink),
        ("fractional timezone parsing", fractional_timezone),
        ("unknown config keys", config_unknown_key),
        ("exit from startup script", rc_process_exit),
        ("import reference settings and history", import_reference_settings_and_history),
    ]
    if uri:
        probes.append(("Ctrl-W on db.version()", lambda binary, home: delete_version_word(binary, home, uri)))
    for label, probe in probes:
        with tempfile.TemporaryDirectory() as home:
            try:
                yield label, probe(binary, home), None
            except (RuntimeError, subprocess.TimeoutExpired) as error:
                yield label, False, error


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("shell", nargs="?", type=Path, default=DIRECTORY / "../../target/debug/mongo-sh")
    parser.add_argument("--strict", action="store_true", help="fail on known differences too")
    parser.add_argument("--uri", help="enable the connected db.version() editing case")
    args = parser.parse_args()
    binary = args.shell.resolve()
    failures = 0
    for label, matched, error in wave4_terminal_outcomes(binary, args.uri):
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
