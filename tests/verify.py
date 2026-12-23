#!/usr/bin/env python3
"""Run every check of the repository and report which ones failed.

Usage: python3 tests/verify.py [suite ...] [--shell PATH] [--jobs N] [--bind ADDRESS]

Builds the shell, then runs the suites at the same time. Every suite that needs
MongoDB gets deployments of its own in Docker, removed when it ends.
"""

import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
from dataclasses import dataclass, field
import os
from pathlib import Path
import subprocess
import sys
import time

from deployment import LOOPBACK, deployment, forwarded, free_ports


ROOT = Path(__file__).resolve().parent.parent
PARITY_SHARDS = 3
PYTHON = [sys.executable, "-B"]
# These share Cargo's build directory, so they run one after the other.
CARGO = {
    "unit": ["cargo", "test", "--locked"],
    "clippy": ["cargo", "clippy", "--locked", "--all-targets", "--", "-D", "warnings"],
}


@dataclass
class Run:
    """One run of a suite: where it logs and what it tests."""

    name: str
    shell: Path
    bind: str
    log: Path
    environment: dict = field(default_factory=dict)

    def command(self, *args, **environment):
        with self.log.open("ab") as log:
            subprocess.run(
                [str(arg) for arg in args], cwd=ROOT, stdin=subprocess.DEVNULL, stdout=log, stderr=log, check=True,
                env={**os.environ, "PYTHONDONTWRITEBYTECODE": "1", **environment})

    def deployment(self, kind):
        return deployment(kind, f"mongo-sh-verify-{os.getpid()}-{self.name}", self.bind)

    def last_line(self):
        lines = self.log.read_text(errors="replace").split("\n") if self.log.exists() else []
        return next((line.strip() for line in reversed(lines) if line.strip()), "")


def script(*args):
    return lambda run: run.command(*args)


def parity(kind, lane, **options):
    def suite(run):
        with run.deployment(kind) as address:
            run.command("bash", "tests/parity/parity.sh", MONGO_SH_BIN=str(run.shell), PARITY_URI=f"mongodb://{address}",
                        PARITY_LANE=lane, PARITY_FRESH_SERVER="1", PARITY_JOBS="4", **options)
    return suite


def connected(program):
    """A Python suite that takes the shell and the URI of a replica set."""
    def suite(run):
        with run.deployment("replica") as address:
            run.command(*PYTHON, program, run.shell, "--uri",
                        f"mongodb://admin:password@{address}/?authSource=admin&directConnection=true")
    return suite


def end_to_end(run):
    with run.deployment("replica") as address:
        run.command("bash", "tests/run_all.sh", MONGOSH=str(run.shell), MONGO_URI=f"mongodb://{address}",
                    MONGO_USER="admin", MONGO_PASS="password")


def tls(run):
    # The suite uses the six ports after the base.
    ports = free_ports(6, {LOOPBACK, run.bind})
    with forwarded(ports, run.bind):
        run.command("bash", "tests/tls/run.sh", MONGOSH=str(run.shell), TLS_BIND_ADDRESS=run.bind,
                    TLS_PORT_BASE=str(ports[0] - 1))


def legacy(run):
    run.command("bash", "tests/compatibility/legacy.sh", MONGOSH=str(run.shell), MONGO_COMPAT_BIND=run.bind,
                MONGO_COMPAT_PORT=str(free_ports(1, {run.bind})[0]))


# The slowest suites come first, so that they do not end up running alone.
SUITES = {
    **{f"parity-{shard}": parity("replica", "default", PARITY_SHARD=f"{shard}/{PARITY_SHARDS}")
       for shard in range(1, PARITY_SHARDS + 1)},
    "e2e": end_to_end,
    "legacy": legacy,
    "tls": tls,
    "sharded": parity("sharded", "sharded"),
    "secondary": parity("secondary", "secondary"),
    "standalone": parity("standalone", "standalone"),
    "failpoint": parity("failpoint", "failpoint"),
    "terminal": connected("tests/parity/terminal.py"),
    "process": connected("tests/parity/process.py"),
    "srv": lambda run: run.command("bash", "tests/srv/run.sh", MONGOSH=str(run.shell)),
    "wire": lambda run: run.command(*PYTHON, "tests/parity/wire_trials.py", run.shell),
    "format": script("cargo", "fmt", "--check"),
    "vendor": script(*PYTHON, "scripts/vendor-patches.py"),
    "results": script(*PYTHON, "tests/parity/test_results.py"),
}


def execute(suite, run):
    """Run a suite and return whether it passed and how long it took."""
    started = time.monotonic()
    try:
        suite(run)
        passed = True
    except (subprocess.CalledProcessError, OSError) as error:
        with run.log.open("a") as log:
            log.write(f"\n{error}\n")
        passed = False
    return passed, time.monotonic() - started


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter,
        epilog="suites: " + " ".join([*CARGO, *SUITES]))
    parser.add_argument("suites", nargs="*", metavar="suite", help="suites to run (default: all)")
    parser.add_argument("--shell", type=Path, help="shell to test (default: build target/debug/mongo-sh)")
    parser.add_argument("--jobs", type=int, default=5, help="suites to run at once (default: %(default)s)")
    parser.add_argument("--bind", default=os.environ.get("VERIFY_BIND", LOOPBACK),
                        help="host address for published Docker ports (default: $VERIFY_BIND or %(default)s)")
    parser.add_argument("--logs", type=Path, default=ROOT / "target/verify", help="log directory (default: target/verify)")
    args = parser.parse_args()
    if unknown := set(args.suites) - {*CARGO, *SUITES}:
        parser.error(f"unknown suites: {' '.join(sorted(unknown))}")
    selected = args.suites or [*CARGO, *SUITES]

    args.logs.mkdir(parents=True, exist_ok=True)
    shell = args.shell or ROOT / "target/debug/mongo-sh"
    failures = []

    def new_run(name):
        log = args.logs / f"{name}.log"
        log.unlink(missing_ok=True)
        return Run(name, shell.resolve(), args.bind, log)

    def report(run, passed, seconds):
        if not passed:
            failures.append(run.name)
        detail = run.last_line() if passed else f"see {run.log}"
        print(f"{'PASS' if passed else 'FAIL'}  {run.name:<11} {seconds:4.0f}s  {detail}", flush=True)

    if not args.shell:
        build = new_run("build")
        passed, seconds = execute(script("cargo", "build", "--locked"), build)
        report(build, passed, seconds)
        if not passed:
            return 1

    def cargo():
        for name in filter(selected.__contains__, CARGO):
            run = new_run(name)
            report(run, *execute(script(*CARGO[name]), run))

    with ThreadPoolExecutor(args.jobs) as executor:
        compiled = executor.submit(cargo)
        runs = {}
        for name in filter(selected.__contains__, SUITES):
            run = new_run(name)
            runs[executor.submit(execute, SUITES[name], run)] = run
        for future in as_completed(runs):
            report(runs[future], *future.result())
        compiled.result()

    print(f"\n{len(failures)} failed: {' '.join(failures)}" if failures else "\nEverything passed.")
    return bool(failures)


if __name__ == "__main__":
    sys.exit(main())
