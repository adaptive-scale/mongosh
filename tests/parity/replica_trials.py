#!/usr/bin/env python3
"""Replay live replica-set findings from waves 1, 5 and 6.

Usage: python3 tests/parity/replica_trials.py --reference /path/to/mongosh
Requires Docker and access to its local bridge addresses. The three mongod
processes run in a disposable container created by this script.
"""

import argparse
from contextlib import contextmanager
import json
import os
from pathlib import Path
import selectors
import subprocess
import tempfile
import time
import uuid

from terminal_checks import DIRECTORY, environment


PORTS = (27017, 27018, 27019)


def docker(*args):
    return subprocess.check_output(["docker", *args], text=True, timeout=30).strip()


class Replica:
    def __init__(self, container, address):
        self.container = container
        self.address = address

    def member(self, port):
        return f"{self.address}:{port}"

    def uri(self, ports=PORTS, **options):
        seeds = ",".join(self.member(port) for port in ports)
        query = {"replicaSet": "rs0", "serverSelectionTimeoutMS": 2000, **options}
        return f"mongodb://{seeds}/?" + "&".join(f"{key}={value}" for key, value in query.items())

    def start(self, port):
        dbpath = f"/tmp/node-{port}"
        docker("exec", self.container, "mkdir", "-p", dbpath)
        docker("exec", self.container, "mongod", "--bind_ip_all", "--port", str(port),
               "--replSet", "rs0", "--dbpath", dbpath, "--pidfilepath", dbpath + "/pid",
               "--logpath", dbpath + "/mongod.log", "--wiredTigerCacheSizeGB", "0.25", "--fork")

    def signal(self, port, name):
        pid = docker("exec", self.container, "cat", f"/tmp/node-{port}/pid")
        docker("exec", self.container, "kill", f"-{name}", pid)

    def shell(self, port, code):
        return docker("exec", self.container, "mongosh", "--quiet",
                      f"mongodb://localhost:{port}/?directConnection=true&serverSelectionTimeoutMS=500",
                      "--eval", code)

    def ready(self, ports=PORTS):
        deadline = time.monotonic() + 60
        while time.monotonic() < deadline:
            for port in ports:
                try:
                    health = self.shell(port, f"""
const info = db.hello();
if (info.isWritablePrimary) {{
    const members = rs.status().members;
    if (members.filter(member => member.stateStr === "SECONDARY").length >= {len(ports) - 1}) print("READY");
}}
""")
                except subprocess.CalledProcessError:
                    continue
                if health == "READY":
                    return port
            time.sleep(0.1)
        raise RuntimeError(f"replica set did not elect a primary for ports {ports}")


@contextmanager
def replica(image):
    name = f"mongosh-parity-replica-{uuid.uuid4().hex[:12]}"
    docker("run", "-d", "--name", name, image, "sleep", "infinity")
    try:
        address = docker("inspect", "-f", "{{range.NetworkSettings.Networks}}{{.IPAddress}}{{end}}", name)
        cluster = Replica(name, address)
        for port in PORTS:
            cluster.start(port)
        members = [{"_id": index, "host": cluster.member(port), "tags": {"member": str(port)}}
                   for index, port in enumerate(PORTS)]
        config = {"_id": "rs0", "members": members, "settings": {"electionTimeoutMillis": 8000}}
        cluster.shell(PORTS[0], f"rs.initiate({json.dumps(config)})")
        cluster.ready()
        yield cluster
    finally:
        docker("rm", "-fv", name)


def command(binary, uri, code):
    return [binary, uri, "--quiet", "--eval", code]


def run(binary, uri, code):
    with tempfile.TemporaryDirectory() as home:
        process = subprocess.run(command(binary, uri, code), env=environment(home), stdin=subprocess.DEVNULL,
                                 text=True, capture_output=True, timeout=20)
    if process.returncode:
        raise RuntimeError(f"shell exited {process.returncode}: {process.stdout}\n{process.stderr}")
    return process.stdout.splitlines()


def run_during_fault(binary, uri, code, fault):
    with tempfile.TemporaryDirectory() as home, subprocess.Popen(
        command(binary, uri, code), env=environment(home), stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE, stderr=subprocess.PIPE,
    ) as process:
        try:
            with selectors.DefaultSelector() as selector:
                selector.register(process.stdout, selectors.EVENT_READ)
                if not selector.select(timeout=20):
                    raise RuntimeError("shell did not signal readiness")
                first = os.read(process.stdout.fileno(), len(b"READY\n"))
            if first != b"READY\n":
                raise RuntimeError(f"expected READY, got {first!r}")
            with fault():
                stdout, stderr = process.communicate(timeout=20)
            if process.returncode:
                raise RuntimeError(f"shell exited {process.returncode}: {stdout!r}\n{stderr!r}")
            return stdout.decode().splitlines()
        finally:
            if process.poll() is None:
                process.kill()
                process.communicate()


READ = """
const c = db.getSiblingDB("__DB__").c;
print("READY");
try { print("read", c.findOne({_id: 1})._id); }
catch (error) { print("read", error.name); }
"""

SLOW_READ = """
const c = db.getSiblingDB("__DB__").c;
print("READY");
try { print("read", c.find({$where: "sleep(10000); return true"}).comment("__DB__").toArray().length); }
catch (error) { print("read", error.name); }
"""

WATCH = """
const c = db.getSiblingDB("__DB__").c;
const stream = c.watch([], {maxAwaitTimeMS: 100});
try {
    stream.tryNext();
    c.insertOne({_id: 2});
    let event;
    for (let attempt = 0; attempt < 10 && !event; attempt++) event = stream.tryNext();
    if (event?.documentKey?._id !== 2) throw Error("missing pre-fault event");
    print("READY");
    for (let attempt = 0; attempt < 40; attempt++) {
        try {
            if (stream.tryNext()) throw Error("unexpected event");
        } catch (error) {
            print("interrupted", error.name);
            break;
        }
    }
    try { print("closed", stream.tryNext()); }
    catch (error) { print("closed", error.name); }
} finally {
    void stream.close();
}
"""


def scenarios(cluster, binary, selected):
    result = {}
    for case in selected:
        primary = cluster.ready()
        secondary = next(port for port in PORTS if port != primary)
        name = "parity_replica_" + uuid.uuid4().hex[:12]
        cluster.shell(primary, f"db.getSiblingDB('{name}').c.insertOne({{_id:1}}, {{writeConcern: {{w:3}}}})")
        if case == "secondary-seed":
            result[case] = run(binary, cluster.uri([secondary], readPreference="secondary"), f"""
const session = db.getMongo().startSession();
try {{
    session.startTransaction();
    const c = session.getDatabase("{name}").c;
    try {{ print("read", c.findOne({{_id: 1}})._id); }}
    catch (error) {{ print("read", error.name); }}
    print("write", c.insertOne({{_id: 2}}).acknowledged);
    session.commitTransaction();
    print("committed");
}} catch (error) {{
    print("transaction", error.name, error.code ?? null);
}} finally {{
    void session.endSession();
}}
""")
            result[case].append(cluster.shell(primary, f"print(db.getSiblingDB('{name}').c.countDocuments())"))
            continue

        @contextmanager
        def lose_member():
            victim = secondary if case == "secondary-loss" else primary
            if case == "primary-query-loss":
                # Wait until the profiled request is running, so the startup
                # connection and the in-flight failure cannot be confused.
                probe = f'print(db.currentOp({{"command.comment":"{name}"}}).inprog.length)'
                deadline = time.monotonic() + 6
                while cluster.shell(primary, probe) != "1":
                    if time.monotonic() >= deadline:
                        raise RuntimeError("slow find did not become visible in currentOp")
            cluster.signal(victim, "KILL")
            try:
                yield
            finally:
                try:
                    if victim == primary:
                        surviving_ports = tuple(port for port in PORTS if port != victim)
                        replacement = cluster.ready(surviving_ports)
                        if cluster.shell(replacement, "print(db.runCommand({ping: 1}).ok)") != "1":
                            raise RuntimeError("the replacement primary did not answer ping")
                finally:
                    cluster.start(victim)

        uri = cluster.uri()
        code = {"secondary-loss": READ, "primary-query-loss": SLOW_READ, "primary-watch-loss": WATCH}[case]
        if case == "secondary-loss":
            uri += f"&readPreference=secondary&readPreferenceTags=member%3A{secondary}&readPreferenceTags="
            code = code.replace('print("READY");', """
if (c.findOne({_id: 1})?._id !== 1) throw Error("missing pre-fault read");
print("READY");
sleep(1500);
""")
        result[case] = run_during_fault(binary, uri, code.replace("__DB__", name), lose_member)
    return result


def interop(cluster, reference, candidate):
    results = {}
    uri = cluster.uri()
    binaries = {"reference": reference, "candidate": candidate}
    for writer, binary in binaries.items():
        name = "parity_interop_" + uuid.uuid4().hex[:12]
        single = run(binary, uri, f"""
const c = db.getSiblingDB("{name}").c;
const key = String.fromCharCode(0xd800) + "x";
print("write", c.insertOne({{_id: 1, [key]: NumberLong("9007199254740993")}}).acknowledged);
print(EJSON.stringify({{long: NumberLong("9007199254740993"), decimal: NumberDecimal("5.00")}},
    {{relaxed: false}}));
""")
        if single[0] != "write true":
            raise RuntimeError(f"{writer} did not acknowledge the interop insert: {single!r}")
        payload = json.dumps(single[1])
        for reader, reader_binary in binaries.items():
            results[f"{writer} to {reader}"] = run(reader_binary, uri, f"""
const json = {payload};
const value = EJSON.parse(json, {{relaxed: false}});
print("exchange", EJSON.stringify(value, {{relaxed: false}}) === json);
try {{
    const doc = db.getSiblingDB("{name}").c.findOne({{_id: 1}});
    const key = Object.keys(doc).find(key => key !== "_id");
    print("key", [...key].map(ch => ch.codePointAt(0).toString(16)).join(","), doc[key].toString());
}} catch (error) {{
    print("read", error.name);
}}
""")
    return results


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("shell", nargs="?", type=Path, default=DIRECTORY / "../../target/debug/mongo-sh")
    parser.add_argument("--reference", type=Path, required=True)
    parser.add_argument("--image", default="mongo:8.0.32")
    parser.add_argument("--strict", action="store_true", help="fail on known differences too")
    parser.add_argument("--show", action="store_true", help="print actual outcomes as JSON")
    cases = ["secondary-seed", "secondary-loss", "primary-query-loss", "primary-watch-loss", "interop"]
    parser.add_argument("--case", action="append", choices=cases)
    args = parser.parse_args()
    chosen = args.case or cases
    topology_cases = [case for case in chosen if case != "interop"]
    reference_binary = args.reference.resolve()
    candidate_binary = args.shell.resolve()
    with replica(args.image) as cluster:
        reference = scenarios(cluster, reference_binary, topology_cases)
        candidate = scenarios(cluster, candidate_binary, topology_cases)
        if "interop" in chosen:
            exchanged = interop(cluster, reference_binary, candidate_binary)
            reference["interop"] = {name: exchanged["reference to reference"] for name in exchanged}
            candidate["interop"] = exchanged
    if args.show:
        print(json.dumps({case: [reference[case], candidate[case]] for case in chosen}, indent=2))
        return 0
    expected = json.loads((DIRECTORY / "replica_trials_expected.json").read_text())
    failures = 0
    for case in chosen:
        pair = [reference[case], candidate[case]]
        reference_expected, *known = expected[case]
        if pair == [reference_expected, reference_expected]:
            print(f"PASS {case}" + (" (known difference resolved)" if known else ""))
        elif not args.strict and known and pair == [reference_expected, known[0]]:
            print(f"KNOWN {case}: {pair!r}")
        else:
            print(f"FAIL {case}: {pair!r}")
            failures += 1
    return bool(failures)


if __name__ == "__main__":
    raise SystemExit(main())
