#!/usr/bin/env python3
"""Replay Wave 4 transaction and shutdown cases on a disposable MongoDB 8.0 replica set.

Start the server with enableTestCommands=true and pass a test administrator URI.
The transaction case checks whether a code-50 commit leaves a lock that blocks
the next process before it enters withTransaction(). The shutdown case reports
the write outcome and the next two pings independently.
"""

import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile
from urllib.parse import parse_qsl, urlencode


AUTH = []
if "PARITY_USER" in os.environ:
    AUTH = ["-u", os.environ["PARITY_USER"], "-p", os.environ.get("PARITY_PASS", ""),
            "--authenticationDatabase", "admin"]


def with_options(uri, **options):
    base, _, query = uri.partition("?")
    params = [(key, value) for key, value in parse_qsl(query, keep_blank_values=True) if key not in options]
    return base + "?" + urlencode(params + list(options.items()))


def shell(binary, uri, home, script):
    return [str(binary), uri, "--quiet", *AUTH, "--eval", script], {
        **os.environ, "HOME": home, "NO_COLOR": "1",
    }


def run(binary, uri, home, script, timeout=15):
    args, env = shell(binary, uri, home, script)
    try:
        return subprocess.run(args, env=env, input="", capture_output=True, text=True, timeout=timeout)
    except subprocess.TimeoutExpired as error:
        error.cmd = binary.name
        raise


def data(result):
    if result.returncode:
        raise RuntimeError(result.stderr.strip() or f"shell exited with status {result.returncode}")
    return json.loads(result.stdout.splitlines()[-1])


def transaction(reference, candidate, uri, home):
    name = f"parity_transaction_sequence_{os.getpid()}"
    script = f"""
const a = db.getSiblingDB("admin"), d = db.getSiblingDB({json.dumps(name)});
print("before drop");
void d.dropDatabase();
print("after drop");
void a.runCommand({{configureFailPoint: "failCommand", mode: {{times: 1}},
    data: {{failCommands: ["commitTransaction"], errorCode: 50}}}});
const session = d.getMongo().startSession();
let callbacks = 0, error;
try {{
    session.withTransaction(() => {{
        callbacks++;
        session.getDatabase(d.getName()).c.insertOne({{_id: 1}});
    }});
}} catch (err) {{
    error = err;
}} finally {{
    void a.runCommand({{configureFailPoint: "failCommand", mode: "off"}});
}}
print(JSON.stringify({{session: EJSON.stringify(session.id), callbacks, code: error?.code,
    labels: error?.errorLabels, stored: d.c.countDocuments()}}));
session.endSession();
"""
    active_sessions = []
    cleanup = 'void db.adminCommand({configureFailPoint:"failCommand",mode:"off"});'
    drop = f"void db.getSiblingDB({json.dumps(name)}).dropDatabase();"

    def release(session):
        command = f"print(db.adminCommand({{killSessions:[EJSON.parse({json.dumps(session)})]}}).ok);"
        if data(run(reference, uri, home, command)) != 1:
            raise RuntimeError("could not release the test session")
        active_sessions.remove(session)

    try:
        first = data(run(reference, uri, home, script))
        active_sessions.append(first.pop("session"))
        print("first process", first)
        assert first.get("code") == 50 and first["callbacks"] == 1 and first["stored"] == 0
        assert "UnknownTransactionCommitResult" in first["labels"]

        args, env = shell(candidate, uri, home, script)
        with subprocess.Popen(args, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE, text=True) as second:
            try:
                # The observer only reads server state and leaves both test sessions alone.
                watch = f"""
const a = db.getSiblingDB("admin");
let waiting = false, pending = [];
for (let i = 0; i < 30 && !waiting; i++) {{
    const operations = a.aggregate([{{$currentOp: {{allUsers: true, idleSessions: true}}}}]).toArray();
    waiting = operations.some(op => op.ns === {json.dumps(name)} && op.command && op.command.dropDatabase && op.waitingForLock);
    pending = operations.filter(op => op.transaction && !op.active && op.lsid).map(op => op.lsid);
    if (!waiting) sleep(100);
}}
print(EJSON.stringify({{waiting, pending}}));
"""
                locks = data(run(reference, uri, home, watch, timeout=8))
                expected_id = json.loads(active_sessions[0])["id"]
                pending = any(session.get("id") == expected_id for session in locks["pending"])
                print("server state", {"waiting": locks["waiting"], "pending": pending})
                try:
                    output, stderr = second.communicate(timeout=3)
                except subprocess.TimeoutExpired:
                    second.kill()
                    output, stderr = second.communicate(timeout=3)
                else:
                    raise RuntimeError(f"second process finished before the timeout: {output} {stderr}")
                assert locks["waiting"] and pending
                assert output.splitlines() == ["before drop"], (output, stderr)
                print("second process timed out in dropDatabase before starting its transaction")
            finally:
                if second.poll() is None:
                    second.kill()
                    second.wait(timeout=3)
        release(active_sessions[0])
        control = data(run(candidate, uri, home, script))
        active_sessions.append(control.pop("session"))
        assert control == first, control
        print("control after releasing the first session", control)
    finally:
        for session in active_sessions[:]:
            release(session)
        run(reference, uri, home, cleanup + drop)


def shutdown(reference, candidate, uri, home):
    for binary in (reference, candidate):
        for retry in ("true", "false"):
            name = f"parity_shutdown_{os.getpid()}_{binary.name.replace('-', '_')}_{retry}"
            target = with_options(uri, retryWrites=retry)
            script = f"""
const a = db.getSiblingDB("admin"), d = db.getSiblingDB({json.dumps(name)});
d.c.insertOne({{_id: 0}});
void a.runCommand({{configureFailPoint: "failCommand", mode: {{times: 1}},
    data: {{failCommands: ["insert"], errorCode: 11600}}}});
function outcome(label, fn) {{
    try {{
        print(JSON.stringify({{label, result: fn()}}));
    }} catch (err) {{
        print(JSON.stringify({{label, name: err.name, code: err.code, codeName: err.codeName,
            labels: err.errorLabels, rawResponseInMessage: String(err.message).includes("RawDocumentBuf")}}));
    }}
}}
outcome("injected insert", () => d.c.insertOne({{_id: 1}}).acknowledged);
outcome("immediate ping", () => d.runCommand({{ping: 1}}).ok);
sleep(11000);
outcome("later ping", () => d.runCommand({{ping: 1}}).ok);
outcome("stored IDs", () => d.c.find().sort({{_id: 1}}).toArray().map(doc => doc._id));
"""
            print(f"{binary.name} retryWrites={retry}", flush=True)
            try:
                result = run(binary, target, home, script, timeout=25)
                print(result.stdout.strip())
                if result.returncode:
                    print(result.stderr.strip())
            except subprocess.TimeoutExpired as error:
                print((error.stdout or b"").decode().strip())
                print("process timed out")
            finally:
                run(reference, uri, home,
                    f'void db.adminCommand({{configureFailPoint:"failCommand",mode:"off"}});'
                    f'void db.getSiblingDB({json.dumps(name)}).dropDatabase();')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--case", choices=("transaction", "shutdown"), default="transaction")
    parser.add_argument("--uri", required=True, help="URI for a disposable replica set")
    parser.add_argument("--reference", type=Path, required=True, help="path to mongosh 2.14.4")
    parser.add_argument("--candidate", type=Path, default=Path(__file__).resolve().parents[2] / "target/debug/mongo-sh")
    args = parser.parse_args()
    uri = with_options(args.uri, directConnection="true", serverSelectionTimeoutMS="1800", connectTimeoutMS="1800")
    with tempfile.TemporaryDirectory() as home:
        test = transaction if args.case == "transaction" else shutdown
        test(args.reference.resolve(), args.candidate.resolve(), uri, home)


if __name__ == "__main__":
    main()
