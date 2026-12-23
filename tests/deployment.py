#!/usr/bin/env python3
"""Disposable MongoDB deployments in Docker for the test suites.

Usage: python3 tests/deployment.py KIND [--name NAME] [--port PORT] [--bind ADDRESS]

Starts a deployment and leaves it running; remove it with `docker rm -fv NAME`.
Every deployment has the administrator admin / password.
"""

import argparse
import asyncio
from contextlib import contextmanager
import errno
import os
from pathlib import Path
import socket
import subprocess
import threading


SCRIPT = Path(__file__).with_name("deployment.sh")
KINDS = ("replica", "enterprise", "failpoint", "standalone", "secondary", "sharded")
# The recorded transcripts come from this version.
IMAGE = os.environ.get("PARITY_IMAGE", "mongo:8.0.32")
# Its licence allows evaluation and development.
ENTERPRISE_IMAGE = "mongodb/mongodb-enterprise-server:8.0-ubi9"
LOOPBACK = "127.0.0.1"
# Ports published on these are reachable on the loopback address as well.
LOCAL = (LOOPBACK, "0.0.0.0")
SERVER_PORT = 27017


def container_ports(kind, ports):
    """The port each published port leads to.

    Clients of the multi-member set connect to the members by the names in its
    configuration, so those listen on the same ports inside the container.
    """
    return ports if kind == "secondary" else [SERVER_PORT]


def start(kind, name, ports, bind=LOOPBACK, image=None):
    image = image or (ENTERPRISE_IMAGE if kind == "enterprise" else IMAGE)
    # The Enterprise image has another user, and already runs as that one.
    user = [] if kind == "enterprise" else ["--user", "mongodb"]
    inner = container_ports(kind, ports)
    publish = [option for port, target in zip(ports, inner, strict=True) for option in ("-p", f"{bind}:{port}:{target}")]
    subprocess.run(
        ["docker", "run", "-d", "--init", "--name", name, *user, *publish, "--entrypoint", "sleep", image,
         "infinity"], check=True, stdout=subprocess.DEVNULL)
    with SCRIPT.open() as script:
        subprocess.run(["docker", "exec", "-i", name, "bash", "-s", kind, *map(str, inner)], stdin=script, check=True)


def remove(name):
    subprocess.run(["docker", "rm", "-fv", name], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False)


def free_ports(count, addresses):
    """Find consecutive ports that are free on every address."""
    if "0.0.0.0" in addresses:
        addresses = {"0.0.0.0"}
    while True:
        with socket.create_server((LOOPBACK, 0)) as probe:
            first = probe.getsockname()[1]
        ports = list(range(first, first + count))
        listeners = []
        try:
            for address in addresses:
                for port in ports:
                    listeners.append(socket.create_server((address, port)))
            return ports
        except OverflowError:
            continue
        except OSError as error:
            if error.errno != errno.EADDRINUSE:
                raise
        finally:
            for listener in listeners:
                listener.close()


async def copy(reader, writer):
    try:
        while data := await reader.read(65536):
            writer.write(data)
            await writer.drain()
    except OSError:
        pass
    finally:
        writer.close()


async def forward_connection(target, reader, writer):
    try:
        server_reader, server_writer = await asyncio.open_connection(*target)
    except OSError:
        writer.close()
        return
    await asyncio.gather(copy(reader, server_writer), copy(server_reader, writer))


@contextmanager
def forwarded(ports, bind):
    """Make ports published on another address reachable on the loopback address.

    The transcripts and certificates name the loopback address.
    """
    if bind in LOCAL:
        yield
        return
    loop = asyncio.new_event_loop()

    async def listen():
        for port in ports:
            await asyncio.start_server(lambda r, w, port=port: forward_connection((bind, port), r, w), LOOPBACK, port)

    loop.run_until_complete(listen())
    thread = threading.Thread(target=loop.run_forever, daemon=True)
    thread.start()
    try:
        yield
    finally:
        loop.call_soon_threadsafe(loop.stop)
        thread.join()


@contextmanager
def deployment(kind, name, bind=LOOPBACK):
    """Run a deployment and give the loopback address of its first server."""
    ports = free_ports(2 if kind == "secondary" else 1, {LOOPBACK, bind})
    try:
        start(kind, name, ports, bind)
        with forwarded(ports, bind):
            yield f"{LOOPBACK}:{ports[0]}"
    finally:
        remove(name)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("kind", choices=KINDS)
    parser.add_argument("--name", default="mongo-sh-parity")
    parser.add_argument("--port", type=int, default=27717, help="published port; a secondary gets the next one")
    parser.add_argument("--bind", default=LOOPBACK, help="host address to publish on (default: %(default)s)")
    parser.add_argument("--image", help=f"server image (default: {IMAGE}, or {ENTERPRISE_IMAGE})")
    args = parser.parse_args()
    ports = [args.port, args.port + 1] if args.kind == "secondary" else [args.port]
    start(args.kind, args.name, ports, args.bind, args.image)
    print(f"mongodb://{args.bind}:{args.port}")


if __name__ == "__main__":
    main()
