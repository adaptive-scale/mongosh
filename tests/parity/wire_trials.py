#!/usr/bin/env python3
"""Replay MongoDB wire cases from waves 5 and 6 against a local test fixture.

Usage: python3 tests/parity/wire_trials.py [shell-binary] [--strict]
       python3 tests/parity/wire_trials.py /path/to/mongosh --strict

The fixture uses no authentication and binds an ephemeral loopback port. It only
implements the BSON types and commands needed by the scenarios below.
"""

import argparse
from dataclasses import dataclass
import json
import os
from pathlib import Path
import re
import socket
import socketserver
import struct
import subprocess
import tempfile
import threading
import time
import traceback

from results import judge, write_results
from terminal_checks import DIRECTORY, environment


@dataclass(frozen=True)
class Int64:
    value: int


def int32(value):
    return struct.pack("<i", value)


def cstring(value):
    return value.encode() + b"\0"


def document(fields):
    body = bytearray()
    for name, value in fields:
        if isinstance(value, bool):
            kind, payload = 8, bytes([value])
        elif isinstance(value, Int64):
            kind, payload = 18, struct.pack("<q", value.value)
        elif isinstance(value, int):
            kind, payload = 16, int32(value)
        elif isinstance(value, str):
            data = cstring(value)
            kind, payload = 2, int32(len(data)) + data
        elif isinstance(value, dict):
            kind, payload = 3, document(value.items())
        elif isinstance(value, list):
            kind, payload = 4, document((str(index), entry) for index, entry in enumerate(value))
        elif isinstance(value, re.Pattern):
            kind, payload = 11, cstring(value.pattern) + cstring("")
        else:
            raise TypeError(type(value))
        body.extend(bytes([kind]) + cstring(name) + payload)
    return int32(len(body) + 5) + body + b"\0"


def request_entries(data):
    """Read the command name and top-level field values used by the fixture."""
    end = struct.unpack_from("<i", data)[0] - 1
    offset = 4
    while offset < end:
        kind = data[offset]
        key_end = data.index(0, offset + 1)
        key = data[offset + 1:key_end].decode()
        offset = key_end + 1
        value = None
        if kind == 2:
            length = struct.unpack_from("<i", data, offset)[0]
            value = data[offset + 4:offset + 3 + length].decode()
            size = length + 4
        elif kind in (3, 4):
            size = struct.unpack_from("<i", data, offset)[0]
            if kind == 4 and key == "cursors":
                value = [item for _, item in request_entries(data[offset:offset + size])]
        elif kind == 5:
            size = struct.unpack_from("<i", data, offset)[0] + 5
        elif kind in (16, 18):
            size = 4 if kind == 16 else 8
            value = int.from_bytes(data[offset:offset + size], "little", signed=True)
        else:
            size = {1: 8, 7: 12, 8: 1, 9: 8, 10: 0, 17: 8}[kind]
        yield key, value
        offset += size


REJECTED_BATCHES = ("first-batch-rejected", "next-batch-rejected")
CLIENT_CLOSE_CASES = ("client-close-with-live-cursor", "client-close-during-getmore", "client-close-after-final-batch")
ENDED_SESSION_CASES = ("read-cursor-after-session-end", "close-cursor-after-session-end")

CURSOR_BATCHES = {
    "empty-first": [(777, [], "test.c"), (0, [5], "test.c")],
    "early-close": [(0, [1], "test.c")],
    "different-namespace": [(777, [1, 2], "test.c"), (0, [3], "other.c")],
    "changed-id": [(777, [1], "test.c"), (888, [2], "test.c"), (0, [3], "test.c")],
    "duplicate-ids": [(777, [1, 1], "test.c"), (0, [1], "test.c")],
    **dict.fromkeys(REJECTED_BATCHES, [(777, [1], "test.c"), (777, [2], "test.c"), (0, [3], "test.c")]),
    "client-close-with-live-cursor": [(777, [1, 2], "test.c"), (0, [3], "test.c")],
    "client-close-during-getmore": [(777, [1], "test.c"), (0, [2], "test.c")],
    "client-close-after-final-batch": [(0, [1, 2], "test.c")],
    "unreachable-cursors": [(777, [1], "test.c"), (0, [2], "test.c")],
    "server-reply-decoration": [(777, [1], "test.c"), (0, [2], "test.c")],
    **dict.fromkeys(ENDED_SESSION_CASES, [(777, [1, 2], "test.c"), (0, [3], "test.c")]),
}


# What Atlas Stream Processing replies, by command in lower case.
STREAM_REPLIES = {
    "processstreamprocessor": {"ok": 1, "name": "temporary", "cursorId": 2},
    "startsamplestreamprocessor": {"ok": 1, "cursorId": 1},
    "getstreamprocessorstats": {"ok": 1, "stats": {"name": "first", "state": "STARTED"}},
    "liststreamprocessors": {"ok": 1, "streamProcessors": [
        {"id": "1", "name": "first", "state": "STARTED", "pipeline": [{"$match": {"a": {"b": {"c": {"d": 1}}}}}]},
        {"id": "2", "state": "unnamed"}]},
    "liststreamconnections": {"ok": 1, "connections": [{"name": "kafka", "type": "kafka"}]},
    "listworkspacedefaults": {"ok": 1, "defaultTierSize": "SP30", "maxTierSize": "SP50"},
}


class MongoFixture(socketserver.ThreadingTCPServer):
    def __init__(self, variant):
        self.variant = variant
        self.requests = []
        self.destinations = []
        self.errors = []
        super().__init__(("127.0.0.1", 0), Handler)

    def handle_error(self, request, client_address):
        self.errors.append(traceback.format_exc())


class Handler(socketserver.StreamRequestHandler):
    def handle(self):
        self.cursor_step = 0
        try:
            while header := self.rfile.read(16):
                length, request_id, _, opcode = struct.unpack("<iiii", header)
                if length < 16 or length > 1024 * 1024:
                    raise ValueError(f"unexpected message length {length}")
                payload = self.rfile.read(length - 16)
                if len(payload) != length - 16:
                    return
                if opcode == 2004:  # OP_QUERY handshake
                    data = payload[payload.index(0, 4) + 9:]
                elif opcode == 2013 and payload[4] == 0:  # OP_MSG first section
                    data = payload[5:]
                else:
                    raise ValueError(f"unexpected request opcode {opcode}")
                entries = list(request_entries(data))
                fields = dict(entries)
                command = next(iter(fields)).lower()
                self.server.requests.append((command, fields))
                if self.server.variant == "command-destination" and fields.get("comment") == "destination-check":
                    self.server.destinations.append([command, [value for key, value in entries if key == "$db"]])
                reply = self.reply(command, fields)
                if reply is None:
                    return
                if not isinstance(reply, bytes):
                    reply = document(reply.items())
                if opcode == 2004:
                    reply = struct.pack("<iqii", 0, 0, 0, 1) + reply
                    response_opcode = 1  # OP_REPLY
                else:
                    reply = b"\0" * 5 + reply
                    response_opcode = 2013
                self.wfile.write(struct.pack("<iiii", len(reply) + 16, 1, request_id, response_opcode) + reply)
        except (BrokenPipeError, ConnectionResetError):
            return

    def reply(self, command, fields):
        variant = self.server.variant
        if command in ("hello", "ismaster"):
            writable = variant not in ("secondary", "no-primary")
            hello = {
                "ok": 1, "ismaster": writable, "isWritablePrimary": writable, "helloOk": True,
                "maxWireVersion": 0 if variant == "old-wire-version" else 17,
                "minWireVersion": 0, "maxBsonObjectSize": 16777216, "maxMessageSizeBytes": 48000000,
                "maxWriteBatchSize": 100000, "logicalSessionTimeoutMinutes": 30,
            }
            if variant == "mongos":
                hello["msg"] = "isdbgrid"
            if variant in ("secondary", "no-primary"):
                hello.update(setName="rs0", secondary=variant == "secondary", hosts=[])
            if variant == "dead-seed":
                member = f"127.0.0.1:{self.server.server_address[1]}"
                hello.update(setName="rs0", hosts=[member], primary=member)
            if variant == "hello-without-primary":
                del hello["ismaster"], hello["isWritablePrimary"]
            return hello
        if variant == "invalid-bson":
            return int32(3)
        if command == "buildinfo":
            return {"ok": 1, "version": "8.0.32", "versionArray": [8, 0, 32, 0]}
        if command == "atlasversion":
            return {"ok": 0, "code": 59, "errmsg": "no such command"}
        if command == "getparameter":
            return {"ok": 1, "featureCompatibilityVersion": {"version": "8.0"}}
        if command == "replsetgetstatus":
            return {"ok": 1, "set": "rs0", "members": []}
        if variant == "empty-command" and command in ("lsid", "$db"):
            return {"ok": 0, "code": 59, "codeName": "CommandNotFound", "errmsg": f"no such command: '{command}'"}
        if variant == "empty-command" and command == "insert":
            return {"ok": 0, "code": 15, "codeName": "Overflow", "errmsg": "fixture rejected nested BSON"}
        if variant == "command-destination" and fields.get("comment") == "destination-check":
            db = fields["$db"]
            if command == "ping":
                return {"ok": 1, "seen": db}
            if command == "checkmetadataconsistency":
                return {"ok": 1, "cursor": {"id": Int64(0), "ns": f"{db}.c", "firstBatch": [{"db": db}]}}
        if variant == "streams" and command in STREAM_REPLIES:
            return STREAM_REPLIES[command]
        if command == "getmoresamplestreamprocessor":
            step = fields["cursorId"]
            return {"ok": 1, "cursorId": step - 1, "messages": [{"step": step, "deep": {"a": {"b": {"c": [1]}}}}]}
        if command == "ping":
            if variant == "unreachable-cursors" and fields.get("comment") == "count closed cursors":
                return {"ok": 1, "killed": sum(cmd == "killcursors" for cmd, _ in self.server.requests)}
            if variant == "codeless":
                return {"ok": 0, "errmsg": "fixture rejected command"}
            if variant == "string-code":
                return {"ok": 0, "code": "42", "errmsg": "fixture rejected command"}
            if variant == "string-ok":
                return {"ok": "1"}
            if variant == "duplicate-ok":
                return document([("ok", 1), ("ok", 0)])
            return {"ok": 1}
        if command == "update":
            return {"ok": 1, "n": 1, "nModified": "1" if variant == "string-nmodified" else 1}
        if command == "insert":
            return {"ok": 1, "n": 1}
        if command in ("find", "getmore", "aggregate"):
            if command == "find" and variant in ("connection-closed", "connection-reset"):
                if variant == "connection-reset":
                    # Closing without lingering sends a reset.
                    self.connection.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("ii", 1, 0))
                    self.rfile.close()
                    self.connection.close()
                return None
            if command == "getmore" and variant == "client-close-during-getmore":
                time.sleep(0.7)
            initial = command != "getmore"
            if command == "find":
                self.cursor_step = 0
            batches = CURSOR_BATCHES.get(variant) if command != "aggregate" else None
            database = fields.get("$db", "test")
            collection = fields.get(command, "c") if initial else fields.get("collection", "c")
            cursor_id, ids, namespace = 0, [], f"{database}.{collection}"
            if batches and self.cursor_step < len(batches):
                cursor_id, ids, namespace = batches[self.cursor_step]
                self.cursor_step += 1
            id_value = "0" if variant == "string-cursor-id" and command == "find" else Int64(cursor_id)
            return {"ok": 1, "cursor": {"id": id_value, "ns": namespace,
                    "firstBatch" if initial else "nextBatch": [{"_id": i} for i in ids]}}
        return {"ok": 1}


PROBES = {
    "empty-command": """
try { db.runCommand({}); }
catch (error) { print(error.name, error.code, error.message); }
try { db.c.stats("bad scale"); }
catch (error) { print("stats", error.name); }
let nested = {};
for (let depth = 0; depth < 500; depth++) nested = {child: nested};
try { db.c.insertOne({_id: 1, nested}); }
catch (error) { print("insert", error.name, error.code); }
print("ping", db.runCommand({ping: 1}).ok);
""",
    "ping": """
try { print("ping", db.runCommand({ping: 1}).ok); }
catch (error) { print("ping", error.name, typeof error.code, error.code ?? null, error.message); }
""",
    "cursor": """
try { print("ids", JSON.stringify(db.c.find().limit(5).toArray().map(doc => doc._id))); }
catch (error) { print("find", error.name, error.code ?? null, error.message); }
print("ping", db.runCommand({ping: 1}).ok);
""",
    "update": """
const result = db.c.updateOne({_id: 1}, {$set: {value: 2}});
print("modified", typeof result.modifiedCount, result.modifiedCount);
""",
    "topology": """
const hello = db.hello();
print("hello", hello.isWritablePrimary ?? null, hello.secondary ?? null, hello.msg ?? null);
print("rs status", rs.status().set);
""",
    "capture": """
db.c.insertOne({_id: 1});
db.c.find({_id: 1}).toArray();
db.c.updateOne({_id: 1}, {$set: {value: 2}});
print("done");
""",
    "command-destination": """
const target = db.getSiblingDB('actual');
const options = {$db: 'caller', comment: 'destination-check'};
print('ping', target.runCommand({ping: 1, ...options}).seen);
print('metadata', JSON.stringify(target.checkMetadataConsistency(options).toArray()));
""",
    "client-close": """
(async () => {
    const child = new Mongo(db.getMongo().getURI());
    const cursor = child.getDB('test').c.find().batchSize(2);
    print('first', cursor.next()._id);
    print('close', String(await child.close()));
    print('state', cursor.isClosed(), cursor.isExhausted());
    try { print('post', cursor.next()._id); }
    catch (error) { print('error', error.name, error.message); }
    print('ping', db.runCommand({ping: 1}).ok);
})();
""",
    "client-close-during-getmore": """
const child = new Mongo(db.getMongo().getURI());
const session = child.startSession();
const cursor = session.getDatabase('test').c.find({}, {}, {signal: new AbortController().signal}).batchSize(1);
print('first', cursor.next()._id);
setTimeout(() => { child.close(); print('close returned'); }, 100);
try { print('post', cursor.next()._id); }
catch (error) { print('error', error.name, error.message); }
print('closed', cursor.isClosed(), cursor.isExhausted(), session.hasEnded());
print('ping', db.runCommand({ping: 1}).ok);
""",
    "ended-session": """
const session = db.getMongo().startSession();
const cursor = session.getDatabase('test').c.find().batchSize(2);
print('first', cursor.next()._id);
session.endSession();
print('ended', session.hasEnded());
if (readAgain) {
    print('buffered', cursor.next()._id);
    try { cursor.next(); }
    catch (error) { print('error', error.name, error.message); }
    print('final next', cursor.next() === null);
}
cursor.close();
print('close ok', db.runCommand({ping: 1}).ok);
""",
    "unreachable-cursors": """
const held = db.c.find().batchSize(1);
print("held first", held.next()._id);
for (let index = 0; index < 24; index++) {
    (() => {
        const cursor = db.c.find().batchSize(1);
        if (cursor.next()._id !== 1) throw new Error("unexpected document");
    })();
}
// Replace the shell's current iterator without opening another server cursor.
db.c.find();
function closedCount() {
    return db.runCommand({ping: 1, comment: "count closed cursors"}).killed;
}
let killed;
for (let attempt = 0; attempt < 50; attempt++) {
    killed = closedCount();
    if (killed === 24) break;
    sleep(20);
}
print("unreachable closed", killed);
print("held open", !held.isClosed());
held.close();
print("all closed", closedCount());
""",
    "server-reply-decoration": """
const getPrototypeOf = Object.getPrototypeOf;
Object.getPrototypeOf = function (value) {
    if (value.ok === 1 || value._id === 2) throw new Error('user override');
    return getPrototypeOf(value);
};
try {
    print('insert', db.c.insertOne({_id: 14}).acknowledged);
    print('find', JSON.stringify(db.c.find().batchSize(1).toArray().map(x => x._id)));
} finally {
    Object.getPrototypeOf = getPrototypeOf;
}
const add = WeakSet.prototype.add;
const has = WeakSet.prototype.has;
WeakSet.prototype.add = WeakSet.prototype.has = function () { throw new Error('user override'); };
try {
    print('ping', db.runCommand({ping: 1}).ok);
    print({value: 1});
} finally {
    WeakSet.prototype.add = add;
    WeakSet.prototype.has = has;
}
void 0;
""",
    "streams": """
print(sp);
try { sp.createStreamProcessor(" ", []); } catch (error) { print(error.name, error.message); }
try { sp.createStreamProcessor("made", {}); } catch (error) { print(error.name, error.message); }
const made = sp.createStreamProcessor("made", [{$match: {a: 1}}], {dlq: {db: "d"}});
print(made.name, JSON.stringify(made.pipeline), JSON.stringify(made.dlq));
print("process", sp.process([{$match: {a: 1}}], {tier: "SP10"}));
try { sp.process({}); } catch (error) { print(error.name, error.message); }
const listed = sp.listStreamProcessors({state: "STARTED"});
print(listed);
print(listed.length, listed[0].name, listed[0].state);
print(sp.listConnections());
print(sp.listWorkspaceDefaults());
print(sp.first.name, sp._hidden, sp.getProcessor({name: "second"}).name);
print(sp.first.start({resumeFromCheckpoint: false}).ok, sp.first.stop().ok, sp.first.drop({force: true}).ok);
print(sp.first.stats({verbose: true}));
print("sample", sp.first.sample());
print(sp.first.modify([{$match: {b: 1}}], {resumeFromCheckpoint: false}).ok, sp.first.modify({tier: "SP30"}).ok);
try { sp.first.modify(); } catch (error) { print(error.name, error.message); }
try { sp.first.modify({a: 1}, {b: 1}); } catch (error) { print(error.name, error.message); }
print(sp.first);
""",
}
SCENARIOS = {
    "empty-command": "empty-command",
    **dict.fromkeys(CURSOR_BATCHES, "cursor"),
    **dict.fromkeys(["codeless", "string-code", "string-ok", "duplicate-ok", "old-wire-version", "invalid-bson"], "ping"),
    "string-cursor-id": "cursor",
    "connection-closed": "cursor",
    "connection-reset": "cursor",
    "dead-seed": "ping",
    "string-nmodified": "update",
    **dict.fromkeys(["standalone", "mongos", "secondary", "no-primary", "hello-without-primary"], "topology"),
    "capture": "capture",
    "command-destination": "command-destination",
    **dict.fromkeys(CLIENT_CLOSE_CASES, "client-close"),
    "client-close-during-getmore": "client-close-during-getmore",
    "unreachable-cursors": "unreachable-cursors",
    "server-reply-decoration": "server-reply-decoration",
    "streams": "streams",
    **dict.fromkeys(ENDED_SESSION_CASES, "ended-session"),
}

BATCH_REJECTION = """
const cursor = db.c.find().batchSize(1);
if (readFirst) print("first", cursor.next()._id);
const failure = {};
const isZero = Long.prototype.isZero;
Long.prototype.isZero = function () { throw failure; };
try { cursor.next(); }
catch (error) { print("same error", error === failure); }
finally { Long.prototype.isZero = isZero; }
print("state", cursor.isClosed(), cursor.isExhausted());
print("remaining", JSON.stringify(cursor.toArray()));
print("ping", db.runCommand({ping: 1}).ok);
"""


def run(binary, variant):
    with MongoFixture(variant) as server, socket.socket() as dead_seed, tempfile.TemporaryDirectory() as home:
        thread = threading.Thread(target=server.serve_forever, kwargs={"poll_interval": 0.05})
        thread.start()
        try:
            port = server.server_address[1]
            address = f"127.0.0.1:{port}"
            options = "directConnection=true"
            if variant == "dead-seed":
                dead_seed.bind(("127.0.0.1", 0))
                address = f"127.0.0.1:{dead_seed.getsockname()[1]},{address}"
                options = "replicaSet=rs0"
            uri = f"mongodb://{address}/test?{options}&serverSelectionTimeoutMS=1500"
            probe = PROBES[SCENARIOS[variant]]
            if variant in REJECTED_BATCHES:
                first = variant == "next-batch-rejected"
                probe = f"const readFirst = {json.dumps(first)};" + BATCH_REJECTION
            if variant in ENDED_SESSION_CASES:
                again = variant == "read-cursor-after-session-end"
                probe = f"const readAgain = {json.dumps(again)};" + probe
            cmd = [binary, uri, "--quiet", "--eval", probe]
            if variant == "server-reply-decoration":
                cmd.append("--deepInspect")
            try:
                result = subprocess.run(cmd, env=environment(home), cwd=home, capture_output=True,
                                        text=True, timeout=15)
                status, stdout, stderr = result.returncode, result.stdout, result.stderr
            except subprocess.TimeoutExpired as error:
                status, stdout, stderr = "timeout", (error.stdout or b"").decode(), (error.stderr or b"").decode()
        finally:
            server.shutdown()
            thread.join()
            # Wait until the last requests of the shell are read.
            server.server_close()
        if server.errors:
            raise RuntimeError(server.errors[0])
        outcome = [status, stdout, stderr]
        if variant == "unreachable-cursors":
            outcome.append(sum(command == "find" for command, _ in server.requests))
        elif variant in CURSOR_BATCHES:
            outcome.append([
                [command, values.get("getMore"), "batchSize" in values]
                for command, values in server.requests if command in ("find", "getmore")
            ])
        if variant in REJECTED_BATCHES or variant in CLIENT_CLOSE_CASES:
            outcome.append([[fields["$db"], fields["killCursors"], fields["cursors"]]
                            for command, fields in server.requests
                            if command == "killcursors"])
        if variant == "server-reply-decoration":
            outcome.append(sum(command == "insert" for command, _ in server.requests))
        if variant == "capture":
            outcome.append([[command, list(values)] for command, values in server.requests
                            if command in ("insert", "find", "update")])
        if variant == "streams":
            outcome.append([[command, values["$db"], [key for key in values if key not in ("lsid", "$db")]]
                            for command, values in server.requests if "stream" in command or "workspace" in command])
        if variant == "command-destination":
            outcome.append(server.destinations)
        if variant == "empty-command":
            outcome.append([command for command, values in server.requests
                            if command in ("lsid", "$db", "insert") or values.get("aggregate") == "c"])
    for index in (1, 2):
        outcome[index] = re.sub(r"127\.0\.0\.1:\d+", "127.0.0.1:<port>", outcome[index])
        outcome[index] = re.sub(r"\bconnection \d+ to ", "connection <id> to ", outcome[index])
    return outcome


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("shell", nargs="?", type=Path, default=DIRECTORY / "../../target/debug/mongo-sh")
    parser.add_argument("--strict", action="store_true", help="fail on known differences too")
    parser.add_argument("--show", action="store_true", help="print actual outcomes as JSON")
    parser.add_argument("--case", action="append", choices=SCENARIOS)
    args = parser.parse_args()
    binary = args.shell.resolve()
    cases = args.case or SCENARIOS
    expected = {} if args.show else json.loads((DIRECTORY / "wire_trials_expected.json").read_text())
    actual = {}
    failures = 0
    results = []
    for variant in cases:
        actual[variant] = result = run(binary, variant)
        if args.show:
            continue
        outcome = judge(variant, result, *expected[variant], strict=args.strict)
        failures += outcome == "unexpected"
        results.append({"id": variant, "outcome": outcome, "topology": "wire-fixture"})
    if args.show:
        print(json.dumps(actual, indent=2))
    else:
        write_results(os.environ.get("PARITY_RESULTS"), "wire", results)
    return bool(failures)


if __name__ == "__main__":
    raise SystemExit(main())
