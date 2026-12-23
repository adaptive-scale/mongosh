#!/usr/bin/env python3
"""Check process behavior against mongosh 2.14.4.

Usage: python3 tests/parity/process.py [shell-binary] [--strict] [--uri REPLICA_SET_URI]
"""

import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import re
import resource
import selectors
import shutil
import signal
import subprocess
import tempfile
import time
from urllib.parse import urlsplit

from network_fixtures import running, SnippetServer, SocksProxy, UpdateServer
from pty_fixture import spawn_terminal
from results import write_results
from terminal_checks import DIRECTORY, environment, PROMPT


def run(binary, home, *args, stdin=b""):
    return subprocess.run(
        [binary, "--nodb", "--quiet", *args],
        cwd=home, env=environment(home), input=stdin, capture_output=True, timeout=20,
    )


def eval_code(binary, home, code):
    return run(binary, home, "--eval", code)


def ready_line(process):
    with selectors.DefaultSelector() as selector:
        selector.register(process.stdout, selectors.EVENT_READ)
        if not selector.select(timeout=15):
            raise RuntimeError("shell did not signal readiness")
        first = os.read(process.stdout.fileno(), len(b"READY\n"))
    if first != b"READY\n":
        raise RuntimeError(f"expected READY, got {first!r}")
    return first


def interrupt(binary, home, signum, *, script_file=False, uri=None, source=None):
    if source is None:
        source = "print('READY'); sleep(30000); print('DONE');"
    args = ["--eval", source]
    if script_file:
        (home / "interrupt.js").write_text(source, encoding="utf-8")
        args = ["--file", "interrupt.js"]
    with subprocess.Popen(
        [binary, uri or "--nodb", "--quiet", *args],
        cwd=home, env=environment(home), stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE, stderr=subprocess.PIPE,
    ) as process:
        try:
            first = ready_line(process)
            # READY is printed immediately before entering the blocking call.
            time.sleep(0.1)
            process.send_signal(signum)
            stdout, stderr = process.communicate(timeout=10)
        finally:
            if process.poll() is None:
                process.kill()
                process.communicate()
    return subprocess.CompletedProcess(process.args, process.returncode, first + stdout, stderr)


def interrupt_database_wait(binary, home, uri, operation, *, script_file=False):
    database = f"parity_interrupt_{home.name}"
    setup = f"const d = db.getSiblingDB('{database}'); const c = d.events; c.insertOne({{_id: 1}});"
    try:
        return interrupt(binary, home, signal.SIGINT, script_file=script_file, uri=uri, source=setup + operation)
    finally:
        cleanup = subprocess.run(
            [binary, uri, "--quiet", "--eval", f"db.getSiblingDB('{database}').dropDatabase()"],
            cwd=home, env=environment(home), capture_output=True, timeout=10,
        )
        if cleanup.returncode:
            raise RuntimeError(f"interrupt fixture cleanup failed: {cleanup.stderr!r}")


def global_configuration(binary, home, contents):
    """Read settings that the system-wide configuration file changes, then change one of them."""
    path = home / "mongosh.conf"
    path.write_text(contents, encoding="utf-8")
    code = """
const show = () => print(config.get('displayBatchSize'), config.get('disableSchemaSampling'), config.get('inspectDepth'));
show(); config.set('displayBatchSize', 3); show(); config.reset('displayBatchSize'); show();
"""
    result = subprocess.run(
        [binary, "--nodb", "--quiet", "--eval", code], cwd=home, stdin=subprocess.DEVNULL, capture_output=True,
        env={**environment(home), "MONGOSH_GLOBAL_CONFIG_FILE_FOR_TESTING": str(path)}, timeout=20)
    result.stdout = result.stdout.replace(os.fsencode(home), b"<home>")
    return result


def through_proxy(binary, home, uri, *, use_environment, exceptions=""):
    """Connect through a SOCKS5 proxy and tell whether it was used."""
    with running(SocksProxy()) as proxy:
        port = proxy.server_address[1]
        variables = environment(home)
        if use_environment:
            variables |= {"ALL_PROXY": f"socks5://user:p%40ss@127.0.0.1:{port}", "NO_PROXY": exceptions}
        else:
            uri += ("&" if "?" in uri else "/?") + (
                f"proxyHost=127.0.0.1&proxyPort={port}&proxyUsername=user&proxyPassword=p%40ss")
        result = subprocess.run([binary, uri, "--quiet", "--eval", "db.runCommand({ping: 1}).ok"], cwd=home,
                                env=variables, stdin=subprocess.DEVNULL, capture_output=True, timeout=20)
        result.stdout += b"used proxy: %d\n" % (proxy.forwarded > 0)
        return result


def update_notice(binary, home):
    """Start three shells: one that finds a new version, one that tells about it, and one with the check turned off."""
    path = home / "mongosh.conf"
    variables = {**environment(home), "MONGOSH_GLOBAL_CONFIG_FILE_FOR_TESTING": str(path)}
    for name in ("CI", "IS_CI"):
        variables.pop(name, None)
    with running(UpdateServer()) as server:
        def checked():
            return any(file.stat().st_size for file in home.glob(".mongodb/*/update-metadata.json"))

        def notice(url):
            path.write_text(f'mongosh:\n  updateURL: "{url}"\n', encoding="utf-8")
            with spawn_terminal([binary, "--nodb"], variables, size=(24, 200)) as terminal:
                output = terminal.expect(PROMPT, seconds=20)
                deadline = time.monotonic() + 5
                while url and not checked() and time.monotonic() < deadline:
                    time.sleep(0.05)
            return b"99.0.0 is available for download" in output

        notices = [notice(server.url), notice(server.url), notice("")]
        return subprocess.CompletedProcess([], 0, f"{notices} {server.requests}\n".encode(), b"")


SNIPPET_OUTPUT = b"""> Snippet repository URL:      <server>/index
  -->  Homepage:             https://example.com/

> Call demo(n).
> Uncaught \rReferenceError: demo is not defined (Try running `snippet install demo` first)
> Running install...
Finished installing snippets: demo
42
MongoshInvalidInputError Unknown snippet "other"
> 44
> Running uninstall...
Done!
> > undefined
> """


def snippets(binary, home):
    """Install, use and remove a snippet at a prompt, and start a second shell in between."""
    with running(SnippetServer()) as server:
        path = home / "mongosh.conf"
        path.write_text(f"mongosh:\n  snippetIndexSourceURLs: {server.url}/index\n  snippetRegistryURL: {server.url}\n",
                        encoding="utf-8")

        def session(*lines, arguments=()):
            result = subprocess.run(
                [binary, "--nodb", "--quiet", *arguments], cwd=home, capture_output=True,
                input="".join(f"{line}\n" for line in lines).encode(),
                env={**environment(home), "MONGOSH_GLOBAL_CONFIG_FILE_FOR_TESTING": str(path)}, timeout=60)
            result.stdout = result.stdout.replace(server.url.encode(), b"<server>")
            return result

        install = """
print(snippet("install", "demo")); print(demo(21));
try { snippet("install", "other") } catch (error) { print(error.name, error.message) }
"""
        results = [
            session("snippet info", "snippet help demo", "demo(20)"),
            session(arguments=["--eval", install]),
            session("demo(22)", "snippet uninstall demo"),
            session("typeof demo"),
        ]
        # mongosh also shows its question when there is no terminal to answer it in.
        results[-1].stdout = re.sub(rb"Installed new snippets .*\n", b"", b"".join(each.stdout for each in results))
        return results[-1]


def call_log(binary, home, uri):
    """List the shell methods that a script calls, as the session log records them."""
    code = """
const c = db.getSiblingDB("parity_log").c;
c.insertOne({secret: 1}); c.find({email: "a@example.com"}).toArray();
try { db.getSiblingDB("admin").dropUser("nobody"); } catch {} [1].forEach(() => c.countDocuments({a: 1})); c.drop();
"""
    result = connected(binary, home, uri, code)
    entries = [json.loads(line) for path in home.glob(".mongodb/*/*_log") for line in path.read_text().splitlines()]
    calls = [entry["attr"] for entry in entries if entry["id"] == 1000000011]
    result.stdout = "".join(f"{call['class']}.{call['method']} {json.dumps(call['arguments'].get('query'))}\n"
                            for call in calls).encode()
    return result


def invalid_script(binary, home, mode):
    source = b"// invalid byte: \xff\nprint('caf\xe9');\n"
    if mode == "rc":
        (home / ".mongoshrc.js").write_bytes(source)
        result = run(binary, home, stdin=b"print('INPUT')\n")
        result.stdout = result.stdout.replace(os.fsencode(home), b"<home>")
        return result
    (home / "input.js").write_bytes(source)
    if mode == "load":
        return eval_code(binary, home, """
try { load('./input.js'); print('LOADED'); }
catch (error) { print(error.message.includes('EILSEQ') ? 'EILSEQ' : error.name); }
""")
    return run(binary, home, "--file", "input.js")


def invalid_filename(binary, home):
    (home / "script-\ufffd.js").write_text("print('FOUND');\n", encoding="utf-8")
    with open(os.fsencode(home) + b"/script-\xff.js", "wb") as raw_path:
        raw_path.write(b"print('RAW PATH');\n")
    return run(binary, home, "--file", b"script-\xff.js")


def timer_rc(binary, home):
    (home / ".mongoshrc.js").write_text(
        "setTimeout(() => print('TIMER'), 50);\n"
        "setTimeout(() => print('LATE RC'), 500);\n",
        encoding="utf-8",
    )
    return run(binary, home, stdin=b"void setTimeout(() => print('LATE INPUT'), 500); print('INPUT')\n")


def disconnected_stdout(binary, home, args, stdin=None):
    with subprocess.Popen(
        [binary, *args], cwd=home, env=environment(home),
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
    ) as process:
        process.stdout.close()
        process.stdout = None
        _, stderr = process.communicate(stdin, timeout=10)
    return subprocess.CompletedProcess(process.args, process.returncode, b"", stderr)


def broken_pipe(binary, home):
    with subprocess.Popen(
        [binary, "--nodb", "--quiet", "--eval",
         "print('READY'); sleep(150); for (let i = 0; i < 100000; i++) print('line' + i);"],
        cwd=home, env=environment(home), stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE, stderr=subprocess.PIPE,
    ) as process:
        try:
            first = ready_line(process)
            process.stdout.close()
            try:
                _, stderr = process.communicate(timeout=8)
                status = process.returncode
            except subprocess.TimeoutExpired:
                process.kill()
                _, stderr = process.communicate()
                status = "timeout"
        finally:
            if process.poll() is None:
                process.kill()
                process.communicate()
    return subprocess.CompletedProcess(process.args, status, first, stderr)


def full_disk(binary, home):
    """Print to a device that has no space left."""
    with open("/dev/full", "wb") as output:
        return subprocess.run([binary, "--nodb", "--quiet", "--eval", "print(1); print(2)"], cwd=home,
                              env=environment(home), stdin=subprocess.DEVNULL, stdout=output, stderr=subprocess.PIPE,
                              timeout=20)


def connected(binary, home, uri, code):
    return subprocess.run([binary, uri, "--quiet", "--eval", code], cwd=home, env=environment(home),
                          stdin=subprocess.DEVNULL, capture_output=True, timeout=20)


def quit_with_open_work(binary, home, uri):
    """Quit during a transaction and count what is left of it on the server."""
    collection = f"db.getSiblingDB('parity_quit_{home.name}').c"
    connected(binary, home, uri, f"""
const c = {collection};
c.insertMany([{{_id: 1}}, {{_id: 2}}]);
const session = db.getMongo().startSession();
session.startTransaction();
session.getDatabase(c.getDB().getName()).c.updateOne({{_id: 1}}, {{$set: {{locked: true}}}});
globalThis.cursor = c.find().batchSize(1);
cursor.next();
quit(0);
""")
    return connected(binary, home, uri, f"""
const c = {collection};
const idle = {{type: 'idleCursor', ns: c.getFullName()}};
print('cursors', db.getSiblingDB('admin').aggregate([
    {{$currentOp: {{idleCursors: true, allUsers: true}}}}, {{$match: idle}}]).toArray().length);
print('modified', c.updateOne({{_id: 1}}, {{$set: {{free: true}}}}, {{maxTimeMS: 2000}}).modifiedCount);
void c.getDB().dropDatabase();
""")


def quit_during_read(binary, home, uri):
    """Quit from a timer while a tailable cursor waits, and check that nothing holds up the exit."""
    collection = f"db.getSiblingDB('parity_tail_{home.name}').c"
    with subprocess.Popen(
        [binary, uri, "--quiet", "--eval", f"""
const c = {collection};
c.getDB().createCollection('c', {{capped: true, size: 8192}});
c.insertOne({{_id: 1}});
const options = {{tailable: true, awaitData: true, signal: new AbortController().signal}};
const cursor = c.find({{}}, {{}}, options).maxAwaitTimeMS(5000).disableBlockWarnings();
cursor.next();
setTimeout(() => {{ print('READY'); quit(7); }}, 100);
cursor.next();
"""], cwd=home, env=environment(home), stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
    ) as process:
        try:
            first = ready_line(process)
            started = time.monotonic()
            stdout, stderr = process.communicate(timeout=15)
            prompt = time.monotonic() - started < 1.5
        finally:
            if process.poll() is None:
                process.kill()
                process.communicate()
    connected(binary, home, uri, f"void {collection}.getDB().dropDatabase();")
    return subprocess.CompletedProcess(
        process.args, process.returncode, first + stdout + f"prompt {prompt}\n".encode(), stderr)


def idle_stream(binary, home, uri):
    """Insert the only event of a stream while forEach waits for it."""
    collection = f"db.getSiblingDB('parity_idle_{home.name}').c"
    with subprocess.Popen(
        [binary, uri, "--quiet", "--eval", f"""
const c = {collection};
const stream = c.watch([], {{maxAwaitTimeMS: 50}});
stream.tryNext();
print('READY');
stream.forEach(event => {{ print(event.documentKey._id); return false; }});
print('closed', stream.isClosed());
void c.getDB().dropDatabase();
"""], cwd=home, env=environment(home), stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
    ) as process:
        try:
            first = ready_line(process)
            time.sleep(0.5)
            connected(binary, home, uri, f"{collection}.insertOne({{_id: 'late'}})")
            stdout, stderr = process.communicate(timeout=15)
        finally:
            if process.poll() is None:
                process.kill()
                process.communicate()
    return subprocess.CompletedProcess(process.args, process.returncode, first + stdout, stderr)


def connect_later(binary, home, uri):
    """Use a connection that a script made in a shell started without one."""
    (home / "connect.js").write_text(f"db = connect({json.dumps(uri)});\n", encoding="utf-8")
    return run(binary, home, "--shell", "connect.js", stdin=b"use parity_empty\nshow collections\ndb.getName()\n")


def banner(binary, home, uri):
    """List the labels of the lines printed before the first prompt."""
    result = subprocess.run([binary, uri], cwd=home, env=environment(home), input=b"", capture_output=True, timeout=20)
    labels = [label for label in (b"Connecting to:", b"Using MongoDB:") if label in result.stdout]
    result.stdout = b" ".join(labels)
    return result


def piped_history(binary, home):
    reference = home / ".mongodb/mongosh/mongosh_repl_history"
    native = home / ".mongodb/mongo-sh/repl_history"
    reference.parent.mkdir(parents=True)
    native.parent.mkdir(parents=True)
    reference.write_bytes(b"newest\nolder\noldest\xff")
    native.write_bytes(b"#V2\noldest\xff\nolder\nnewest\n")
    result = run(binary, home, stdin=b"print(JSON.stringify(history())); print('INPUT')\n")
    expected = b'> ["oldest\xef\xbf\xbd","older"]\nINPUT\n\n> '
    if outcome(result) != success(expected):
        return result
    expected_files = {
        reference: b"newest\nolder\noldest\xef\xbf\xbd",
        native: b"#V2\noldest\xef\xbf\xbd\nolder\nnewest\n",
    }
    if not any(path.read_bytes() == contents for path, contents in expected_files.items()):
        raise RuntimeError("piped history did not rewrite invalid UTF-8")
    return result


def piped_history_limit(binary, home, limit):
    reference = home / ".mongodb/mongosh/mongosh_repl_history"
    native = home / ".mongodb/mongo-sh/repl_history"
    reference.parent.mkdir(parents=True)
    reference.write_bytes(b"newest\nolder\noldest")
    (reference.parent / "config").write_text(f'{{"historyLength":{limit}}}', encoding="utf-8")
    command = (
        b"print(JSON.stringify(history())); if (false) db.auth('u', 'PIPE_HISTORY_DUMMY');\n"
        b"print('INPUT')\n"
    )
    first = run(binary, home, stdin=command)
    persisted = native if native.exists() else reference
    expected = b""
    if limit:
        expected = b"#V2\nolder\nnewest\n" if persisted == native else b"newest\nolder"
    if persisted.read_bytes() != expected:
        raise RuntimeError("history was not trimmed, or piped commands were saved")
    relaunched = run(binary, home, stdin=b"print(JSON.stringify(history()))\n")
    if persisted.read_bytes() != expected:
        raise RuntimeError("history changed after relaunch with no new history entries")
    status = first.returncode or relaunched.returncode
    return subprocess.CompletedProcess(first.args, status, first.stdout + relaunched.stdout,
                                       first.stderr + relaunched.stderr)


def outcome(result):
    # Compare stable diagnostics and observable output without engine stacks or process IDs.
    diagnostics = tuple(label for label, fragment in [
        ("interrupted", b"MongoshInterruptedError"),
        ("range error", b"RangeError: Maximum call stack size exceeded"),
        ("stack overflow", b"stack overflow"),
        ("UTF-8 argv panic", b"panicked"),
        ("invalid UTF-8 file", b"EILSEQ"),
        ("timer rejection in sleep", b"Error: timer rejection in sleep"),
        ("timer exception in sleep", b"Error: timer exception in sleep"),
        ("internal error", b"MongoshInternalError"),
    ] if fragment in result.stderr)
    return result.returncode, result.stdout, diagnostics or (() if not result.stderr else (result.stderr,))


def success(stdout):
    return 0, stdout, ()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("shell", nargs="?", type=Path, default=DIRECTORY / "../../target/debug/mongo-sh")
    parser.add_argument("--strict", action="store_true", help="fail on known differences too")
    parser.add_argument("--uri", help="replica set URI for the cases that need a server")
    parser.add_argument("--only", action="append", help="run the checks whose label contains this text")
    parser.add_argument("--jobs", type=int, default=4, help="checks to run at once (default: 4)")
    args = parser.parse_args()
    binary = args.shell.resolve()
    # The candidate can abort in a depth probe. Avoid creating a core file.
    _, hard_limit = resource.getrlimit(resource.RLIMIT_CORE)
    resource.setrlimit(resource.RLIMIT_CORE, (0, hard_limit))
    recursion = """
function descend(n) { return n ? 1 + descend(n - 1) : 0; }
let result = -1;
try { result = descend(50000); } catch (error) { print(error.name); }
print('DONE', result);
"""
    ejson = """
let value = 1;
for (let depth = 0; depth < 5000; depth++) value = {a: value};
try { print(EJSON.stringify(value).length); } catch (error) { print(error.name); }
print('DONE');
"""
    stopped = b"READY\nStopping execution..."
    interrupted = (1, stopped, ("interrupted",))
    sleeping_script = """
void setTimeout(() => { CALLBACK }, 1);
void setTimeout(() => print('later timer'), 5);
try { sleep(50); } catch { print('caught in sleep'); }
print('after sleep');
"""
    cases = [
        ("invalid eval bytes", lambda home: eval_code(binary, home, b"print('caf\xe9')"),
         success(b"caf\xef\xbf\xbd\n"), None),
        ("invalid filename bytes", lambda home: invalid_filename(binary, home),
         success(b"FOUND\n"), None),
        ("invalid script bytes via --file", lambda home: invalid_script(binary, home, "file"),
         success(b"caf\xef\xbf\xbd\n"), None),
        ("invalid script bytes via load", lambda home: invalid_script(binary, home, "load"),
         success(b"caf\xef\xbf\xbd\nLOADED\n"), None),
        ("invalid startup script bytes", lambda home: invalid_script(binary, home, "rc"),
         success(b"caf\xef\xbf\xbd\n> INPUT\n\n> "), None),
        ("startup timer at EOF", lambda home: timer_rc(binary, home),
         success(b"> INPUT\n\n> TIMER\n"), None),
        ("invalid history bytes in pipe mode", lambda home: piped_history(binary, home),
         success(b'> ["oldest\xef\xbf\xbd","older"]\nINPUT\n\n> '), None),
        ("piped history limit, redaction and relaunch", lambda home: piped_history_limit(binary, home, 2),
         success(b'> ["older"]\n\n> INPUT\n\n> > ["older"]\n\n> '), None),
        ("zero history limit at pipe startup", lambda home: piped_history_limit(binary, home, 0),
         success(b'> []\n\n> INPUT\n\n> > []\n\n> '), None),
        ("stdin without final newline", lambda home: run(binary, home, stdin=b"print(42)"),
         success(b"> 42\n\n"), None),
        ("stdin with final newline", lambda home: run(binary, home, stdin=b"print(42)\n"),
         success(b"> 42\n\n> "), None),
        ("complete multiline stdin without final newline",
         lambda home: run(binary, home, stdin=b"print(\n42)"), success(b"> | 42\n\n"), None),
        ("incomplete multiline stdin", lambda home: run(binary, home, stdin=b"({\n"),
         success(b"> | "), None),
        ("piped CRLF, CR and invalid UTF-8", lambda home: run(binary, home,
         stdin=b"print(1)\r\nprint(2)\rprint('caf\xff')"),
         success(b"> 1\n\n> 2\n\n> caf\xef\xbf\xbd\n\n"), None),
        ("SIGINT in eval", lambda home: interrupt(binary, home, signal.SIGINT),
         success(stopped), None),
        ("SIGINT in a script file", lambda home: interrupt(binary, home, signal.SIGINT, script_file=True),
         interrupted, None),
        ("SIGTERM in eval", lambda home: interrupt(binary, home, signal.SIGTERM),
         (-signal.SIGTERM, b"READY\n", ()), None),
        ("closed stdout pipe", lambda home: broken_pipe(binary, home),
         ("timeout", b"READY\n", ()), success(b"READY\n")),
        ("closed stdout in piped REPL", lambda home: disconnected_stdout(binary, home,
         ["--nodb", "--quiet"], b"// no result to print\n"),
         success(b""), None),
        ("full disk", lambda home: full_disk(binary, home), success(None),
         (1, None, (b"mongo-sh: cannot write output: No space left on device (os error 28)\n",))),
        ("closed stdout for --help", lambda home: disconnected_stdout(binary, home, ["--help"]),
         success(b""), None),
        ("closed stdout for --version", lambda home: disconnected_stdout(binary, home, ["--version"]),
         success(b""), None),
        ("closed stdout during banner", lambda home: disconnected_stdout(binary, home,
         ["--nodb", "--quiet=false", "--eval", "1 + 1"]),
         success(b""), None),
        ("closed stdout during JSON error", lambda home: disconnected_stdout(binary, home,
         ["--nodb", "--quiet", "--json=canonical", "--eval", "throw new Error('marker')"]),
         (1, b"", ()), None),
        ("unhandled timer rejection during sleep", lambda home: eval_code(binary, home,
         sleeping_script.replace("CALLBACK", "void Promise.reject(new Error('timer rejection in sleep'));")),
         (1, b"", ("timer rejection in sleep",)), None),
        ("uncaught timer callback during sleep", lambda home: eval_code(binary, home,
         sleeping_script.replace("CALLBACK", "throw new Error('timer exception in sleep');")),
         (1, b"", ("timer exception in sleep",)), None),
        ("timer rejection handled in a microtask during sleep", lambda home: eval_code(binary, home,
         sleeping_script.replace("CALLBACK", "let p = Promise.reject(42); queueMicrotask(() => p.catch(() => print('handled')));")),
         success(b"handled\nlater timer\nafter sleep\n"), None),
        ("ordinary JavaScript recursion", lambda home: eval_code(binary, home, recursion.replace("50000", "100")),
         success(b"DONE 100\n"), None),
        ("uncaught JavaScript recursion depth", lambda home: eval_code(binary, home,
         "function descend(n) { if (n) descend(n - 1); } descend(50000);"),
         (1, b"", ("range error",)), None),
        # mongosh's async rewrite leaks a rejection past the synchronous try/catch.
        ("caught JavaScript recursion depth", lambda home: eval_code(binary, home, recursion),
         (1, b"DONE NaN\n", ("range error",)), success(b"RangeError\nDONE -1\n")),
        ("EJSON depth", lambda home: eval_code(binary, home, ejson),
         success(b"RangeError\nDONE\n"), None),
        ("JSON.parse depth", lambda home: eval_code(binary, home,
         "const value = JSON.parse('['.repeat(100000) + ']'.repeat(100000)); print(value.length, Array.isArray(value[0]));"),
         success(b"1 true\n"), None),
        ("system-wide configuration", lambda home: global_configuration(binary, home,
         "net:\n  port: 1\nmongosh:\n  displayBatchSize: 7\n  inspectDepth: deep\n  other: 1\n  disableSchemaSampling: true\n"),
         success(b'Warning: Ignoring config option "inspectDepth" from <home>/mongosh.conf: '
                 b"inspectDepth must be a positive integer\n"
                 b'Warning: Ignoring config option "other" from <home>/mongosh.conf: other is not a known config option\n'
                 b"7 true 6\n3 true 6\n20 true 6\n"), None),
        ("system-wide configuration in Extended JSON", lambda home: global_configuration(binary, home,
         '{"displayBatchSize": {"$numberInt": "9"}, "disableSchemaSampling": true}'),
         success(b"9 true 6\n3 true 6\n20 true 6\n"), None),
        ("notice about a new version", lambda home: update_notice(binary, home),
         success(b"[False, True, False] 1\n"), None),
    ]
    if shutil.which("npm"):
        cases.append(("snippets", lambda home: snippets(binary, home), success(SNIPPET_OUTPUT), None))
    else:
        print("SKIP snippets: npm is not installed")
    offline = {case[0] for case in cases}
    if args.uri:
        cases.extend([
            ("SIGINT during a query", lambda home: interrupt_database_wait(binary, home, args.uri,
             "print('READY'); c.findOne({$where: 'sleep(5000); return true'}); print('DONE');"),
             interrupted, None),
            ("SIGINT during change-stream next", lambda home: interrupt_database_wait(binary, home, args.uri,
             "const stream = c.watch().disableBlockWarnings(); stream.tryNext(); print('READY'); stream.next();"
             "print('DONE');", script_file=True), interrupted, None),
            ("quit during a transaction", lambda home: quit_with_open_work(binary, home, args.uri),
             success(b"cursors 0\nmodified 1\n"), None),
            ("quit from a timer during a read", lambda home: quit_during_read(binary, home, args.uri),
             (1, b"READY\nprompt True\n", ("internal error",)), (7, b"READY\nprompt True\n", ())),
            ("forEach on an idle change stream", lambda home: idle_stream(binary, home, args.uri),
             success(b"READY\nlate\nclosed true\n"), None),
            ("connection made by a script in a shell without one", lambda home: connect_later(binary, home, args.uri),
             success(b"rs0 [direct: primary] test> switched to db parity_empty\n"
                     b"rs0 [direct: primary] parity_empty> \nrs0 [direct: primary] parity_empty> parity_empty\n"
                     b"rs0 [direct: primary] parity_empty> "), None),
            ("banner of an interactive shell", lambda home: banner(binary, home, args.uri),
             success(b"Connecting to: Using MongoDB:"), None),
            ("shell methods in the session log", lambda home: call_log(binary, home, args.uri),
             success(b'Database.getSiblingDB null\nCollection.insertOne null\nCollection.find {"email": "<email>"}\n'
                     b'Database.getSiblingDB null\nDatabase.dropUser null\nCollection.countDocuments {"a": 1}\n'
                     b"Collection.drop null\n"), None),
            ("SOCKS5 proxy in the connection string", lambda home: through_proxy(binary, home, args.uri,
             use_environment=False), success(b"1\nused proxy: 1\n"), None),
            ("SOCKS5 proxy in ALL_PROXY", lambda home: through_proxy(binary, home, args.uri,
             use_environment=True), success(b"1\nused proxy: 1\n"), None),
            ("host in NO_PROXY", lambda home: through_proxy(binary, home, args.uri,
             use_environment=True, exceptions=urlsplit(args.uri).hostname), success(b"1\nused proxy: 1\n"),
             success(b"1\nused proxy: 0\n")),
        ])

    if args.only:
        cases = [case for case in cases if any(text in case[0] for text in args.only)]

    def attempt(case):
        with tempfile.TemporaryDirectory() as home:
            try:
                return outcome(case[1](Path(home))), None
            except (RuntimeError, subprocess.TimeoutExpired) as error:
                return None, error

    failures = 0
    results = []
    with ThreadPoolExecutor(args.jobs) as executor:
        attempts = list(zip(cases, executor.map(attempt, cases)))
    for (label, _, expected, known), (actual, error) in attempts:
        topology = "offline" if label in offline else "replica"
        if error:
            print(f"FAIL {label}: {error}")
            failures += 1
            results.append({"id": label, "outcome": "unexpected", "topology": topology})
            continue
        if actual == expected:
            status = "matched"
            suffix = " (known difference resolved)" if known and not args.strict else ""
            print(f"PASS {label}{suffix}")
        elif actual == known and not args.strict:
            status = "known"
            print(f"KNOWN {label}: {actual!r}")
        else:
            failures += 1
            status = "unexpected"
            print(f"FAIL {label}: expected {expected!r}, got {actual!r}")
        results.append({"id": label, "outcome": status, "topology": topology})
    write_results(os.environ.get("PARITY_RESULTS"), "process", results)
    return int(bool(failures))


if __name__ == "__main__":
    raise SystemExit(main())
