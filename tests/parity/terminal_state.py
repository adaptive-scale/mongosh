"""Startup files, settings, history and environment probes."""

import json
import os
from pathlib import Path
import re
import subprocess

from pty_fixture import spawn_terminal
from terminal_checks import PROMPT, Check, environment, in_terminal, open_shell


CONFIG_PATHS = (".mongodb/mongosh/config", ".mongodb/mongo-sh/config.json")
HISTORY_PATHS = (".mongodb/mongosh/mongosh_repl_history", ".mongodb/mongo-sh/repl_history")
CLI_ARGUMENTS = [
    ("explicit quiet=false banner", ["--quiet=false"], 0, rb"Using (?:Mongosh|mongo-sh):"),
    ("legacy -uri option rejection", ["--quiet", "-uri", "mongodb://127.0.0.1:1"], 1,
     rb"unrecognized option: -uri\b"),
    ("bare dash rejection", ["--quiet", "-"], 1, rb"unrecognized option: -\r?\n"),
    ("dash script filename", ["--quiet", "--file", "-"], 1, rb"open '/[^']*-'"),
]


def repl_state(binary, home, _uri):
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
    terminal.send(b'db.auth("fixture-user", "' + secret + b'")\n')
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


def error_headline(binary, home, _uri):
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


def locale_environment(binary, home, _uri):
    env = {**environment(home), "LC_ALL": "", "LC_MESSAGES": "", "LANG": "de_DE.UTF-8"}
    result = subprocess.run(
        [binary, "--nodb", "--quiet", "--locale", "fr_FR", "--eval",
         "print(Intl.NumberFormat().resolvedOptions().locale, (1234567.891).toLocaleString())"],
        env=env, capture_output=True, timeout=10,
    )
    return result.returncode == 0 and result.stdout == b"de-DE 1.234.567,891\n"


def custom_prompt(binary, home, _uri):
    for code, prompt in [
        ("prompt = function () { return 'FUNC>'; };", b"FUNC>"),
        ("prompt = 'TEXT>'", b"TEXT>"),
    ]:
        (Path(home) / ".mongoshrc.js").write_text(code + "\n", encoding="utf-8")
        with open_shell(binary, home, prompt=prompt) as terminal:
            terminal.send(b"20 + 22\r")
            if not terminal.read(rb"[\r\n]42[\r\n]+" + prompt)[1]:
                return False
    return True


def rc_directory(binary, home, _uri):
    (Path(home) / ".mongoshrc.js").mkdir()
    result = subprocess.run(
        [binary, "--nodb", "--quiet"], env=environment(home), input=b"print(42)\nexit\n",
        capture_output=True, timeout=25,
    )
    return result.returncode == 0 and b"EISDIR" in result.stdout + result.stderr and b"42" in result.stdout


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


def config_write_failure(binary, home, _uri):
    # Block writes at either shell's config location without relying on file permissions.
    for path in CONFIG_PATHS:
        (Path(home) / path).mkdir(parents=True)
    return blocked_config(binary, home, 6)


def readonly_home(binary, home, _uri):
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


def readonly_config(binary, home, _uri):
    if os.geteuid() == 0:
        return config_write_failure(binary, home, _uri)
    contents = '{"enableTelemetry": false, "inspectDepth": 1}'
    for path in CONFIG_PATHS:
        config = Path(home) / path
        config.parent.mkdir(parents=True)
        config.write_text(contents, encoding="utf-8")
        config.chmod(0o444)
    return blocked_config(binary, home, 1) and all((Path(home) / path).read_text() == contents for path in CONFIG_PATHS)


def history_directory(binary, home, _uri):
    for path in HISTORY_PATHS:
        (Path(home) / path).mkdir(parents=True)
    result = subprocess.run(
        [binary, "--nodb", "--quiet"], env=environment(home), input=b"print(42)\n",
        capture_output=True, timeout=25,
    )
    if (result.returncode or b"Error: Could not open history file." not in result.stdout + result.stderr
            or b"history will not be persisted" not in result.stdout + result.stderr or b"42" not in result.stdout):
        return False
    with open_shell(binary, home) as terminal:
        terminal.send(b"print(42)\r")
        terminal.expect(rb"[\r\n]42[\r\n]+[ ]*> ")
        terminal.send(b"print(history().includes('print(42)'))\r")
        terminal.expect(rb"[\r\n]true[\r\n]+[ ]*> ")
    with open_shell(binary, home) as terminal:
        terminal.send(b"print(history().includes('print(42)'))\r")
        return terminal.read(rb"[\r\n]false[\r\n]+[ ]*> ")[1]


def non_regular_state_paths(binary, home, _uri):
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
    with open_shell(binary, home, prompt=warning_and_prompt) as terminal:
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


def concurrent_history(binary, home, _uri):
    history = Path(home) / ".mongodb" / "mongo-sh" / "repl_history"
    commands = []
    with open_shell(binary, home) as first, open_shell(binary, home) as second:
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
    with open_shell(binary, home) as relaunched:
        relaunched.send(b"print(JSON.stringify(history()))\r")
        # history() excludes the current input, which was recorded before evaluation.
        return relaunched.read(re.escape(json.dumps(entries, separators=(",", ":")).encode()))[1]


def discard_state_with_null_device(binary, home, _uri):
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


def lossy_state_read(binary, home, _uri):
    base = Path(home) / ".mongodb" / "mongo-sh"
    base.mkdir(parents=True)
    (base / "config.json").write_bytes(b'{"inspectDepth": 3, "unknown": "caf\xe9"}')
    history = base / "repl_history"
    history.write_bytes(b"#V2\nprint('before')\nprint('caf\xe9')\nprint('after')\n")
    result = eval_config(binary, home, 'print(config.get("inspectDepth"))')
    if result.returncode or result.stdout != b"3\n":
        return False
    with open_shell(binary, home) as terminal:
        terminal.send(b"\x1b[A")
        terminal.expect(rb"print\('after'\)")
        terminal.send(b"\r")
        terminal.expect(rb"[\r\n]after[\r\n]+[ ]*> ")
        terminal.send(b"print('kept')\r")
        terminal.expect(rb"[\r\n]kept[\r\n]+[ ]*> ")
    contents = history.read_text(encoding="utf-8")
    return contents == "#V2\nprint('before')\nprint('caf\ufffd')\nprint('after')\nprint('kept')\n"


def private_history_symlink(binary, home, _uri):
    base = Path(home) / ".mongodb" / "mongo-sh"
    base.mkdir(parents=True)
    target = base / "history-target"
    target.write_text("#V2\n", encoding="utf-8")
    target.chmod(0o644)
    history = base / "repl_history"
    history.symlink_to(target)
    with open_shell(binary, home) as terminal:
        terminal.send(b"print(4242)\r")
        terminal.expect(rb"[\r\n]4242[\r\n]+[ ]*> ")
    return (history.is_symlink() and (target.stat().st_mode & 0o777) == 0o600
            and target.read_text(encoding="utf-8") == "#V2\nprint(4242)\n")


def config_unknown_key(binary, home, _uri):
    for path in CONFIG_PATHS:
        config = Path(home) / path
        config.parent.mkdir(parents=True)
        config.write_text(
            '{"enableTelemetry": false, "unknownKey": {"value": 7}, "__proto__": {"custom": true}}', encoding="utf-8",
        )
    result = eval_config(
        binary, home,
        'print(config.get("unknownKey").value); print(config.set("unknownKey", 8)); config.set("inspectDepth", 2)',
    )
    relaunched = eval_config(
        binary, home,
        'print(config.get("unknownKey").value, config.get("inspectDepth"), config.get("__proto__").custom)',
    )
    configs = [json.loads((Path(home) / path).read_text(encoding="utf-8")) for path in CONFIG_PATHS]
    return (result.returncode == relaunched.returncode == 0
            and b"7" in result.stdout.splitlines()
            and b'Option "unknownKey" is not available in this environment' in result.stdout
            and b"7 2 true" in relaunched.stdout.splitlines()
            and any(config.get("inspectDepth") == 2 and config.get("unknownKey") == {"value": 7}
                    and config.get("__proto__") == {"custom": True} for config in configs))


def rc_process_exit(binary, home, _uri):
    (Path(home) / ".mongoshrc.js").write_text('print("rc started"); process.exit(3);\n', encoding="utf-8")
    result = subprocess.run(
        [binary, "--nodb", "--quiet"], env=environment(home), input=b"print(42)\nexit\n",
        capture_output=True, timeout=25,
    )
    return result.returncode == 3 and b"rc started" in result.stdout and b"42" not in result.stdout


def import_reference_settings_and_history(binary, home, _uri):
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
    with open_shell(binary, home) as terminal:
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
    with open_shell(binary, home) as terminal:
        terminal.send(b"""print(config.get('inspectDepth'), history().includes("'import-later'"))\r""")
        return terminal.read(rb"[\r\n]3 false[\r\n]")[1]


def fractional_timezone(binary, home, _uri):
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


def cli_argument(args, status, pattern):
    def check(binary, home, _uri):
        # Feed stdin to verify that "-" never runs it as a script.
        evaluation = [] if "--file" in args else ["--eval", 'print("ran")']
        result = subprocess.run(
            [binary, "--nodb", *evaluation, *args], env=environment(home), input=b"print(99)\n",
            capture_output=True, timeout=10,
        )
        return (
            result.returncode == status
            and re.search(pattern, result.stdout + result.stderr) is not None
            and b"99" not in result.stdout.splitlines()
            and (status != 0 or b"ran" in result.stdout.splitlines())
        )
    return check


CHECKS = [
    Check("rc loading and config persistence", repl_state),
    Check("history recall and redaction", in_terminal(history_recall)),
    Check("private values redacted from history", in_terminal(redacted_history)),
    Check("error headline escaping", error_headline),
    *(Check(label, cli_argument(*expected)) for label, *expected in CLI_ARGUMENTS),
    Check("LANG and --locale", locale_environment),
    Check("custom prompt", custom_prompt),
    Check("rc directory diagnostic", rc_directory),
    Check("config write warning", config_write_failure),
    Check("read-only config", readonly_config),
    Check("unwritable HOME", readonly_home),
    Check("history directory diagnostic", history_directory),
    Check("named pipes in state paths", non_regular_state_paths),
    Check("concurrent terminal history", concurrent_history),
    Check("state paths redirected to null device", discard_state_with_null_device),
    Check("invalid UTF-8 in settings and terminal history", lossy_state_read),
    Check("private history through a symlink", private_history_symlink),
    Check("fractional timezone parsing", fractional_timezone),
    Check("unknown config keys", config_unknown_key),
    Check("exit from startup script", rc_process_exit),
    Check("import reference settings and history", import_reference_settings_and_history),
]
