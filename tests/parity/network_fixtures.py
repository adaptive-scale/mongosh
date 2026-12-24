"""Small servers that the process probes let a shell connect to."""

from contextlib import contextmanager
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import base64
import io
import json
import re
import select
import socket
import socketserver
import tarfile
import threading

from wire_trials import document


@contextmanager
def running(server):
    """Serve requests in the background."""
    with server:
        threading.Thread(target=server.serve_forever, kwargs={"poll_interval": 0.05}).start()
        try:
            yield server
        finally:
            server.shutdown()


class SocksProxy(socketserver.ThreadingTCPServer):
    """A SOCKS5 proxy for one user that counts the connections it forwards."""

    daemon_threads = True

    def __init__(self):
        self.forwarded = 0
        super().__init__(("127.0.0.1", 0), SocksHandler)


class SocksHandler(socketserver.BaseRequestHandler):
    def read(self, size):
        data = b""
        while len(data) < size:
            data += self.request.recv(size - len(data)) or self.fail()
        return data

    def fail(self):
        raise ConnectionError("the client closed the connection")

    def handle(self):
        self.read(self.read(2)[1])
        self.request.sendall(b"\5\2")
        user = self.read(self.read(2)[1])
        password = self.read(self.read(1)[0])
        accepted = (user, password) == (b"user", b"p@ss")
        self.request.sendall(bytes([1, 0 if accepted else 1]))
        if not accepted:
            return
        kind = self.read(4)[3]
        size = {1: 4, 4: 16}.get(kind) or self.read(1)[0]
        host = self.read(size)
        host = host.decode() if kind == 3 else socket.inet_ntop(socket.AF_INET if kind == 1 else socket.AF_INET6, host)
        port = int.from_bytes(self.read(2), "big")
        with socket.create_connection((host, port), timeout=10) as server:
            self.request.sendall(b"\5\0\0\1" + bytes(6))
            self.server.forwarded += 1
            peers = {self.request: server, server: self.request}
            while True:
                for source in select.select(list(peers), [], [])[0]:
                    data = source.recv(65536)
                    if not data:
                        return
                    peers[source].sendall(data)


def uncompressed_brotli(data):
    """Wrap data in a Brotli stream, because Python has no encoder."""
    assert len(data) <= 1 << 16
    header = (len(data) - 1) << 4 | 1 << 20
    return header.to_bytes(3, "little") + data + b"\3"


class FileHandler(BaseHTTPRequestHandler):
    """Serve the entries of the server's `files`."""

    def do_GET(self):
        self.server.requests += 1
        contents = self.server.files.get(self.path)
        self.send_response(404 if contents is None else 200)
        self.send_header("content-length", str(len(contents or b"")))
        self.end_headers()
        self.wfile.write(contents or b"")

    def log_message(self, *_):
        pass


class FileServer(ThreadingHTTPServer):
    daemon_threads = True

    def __init__(self):
        super().__init__(("127.0.0.1", 0), FileHandler)
        self.url = f"http://127.0.0.1:{self.server_port}"
        self.files = {}
        self.requests = 0


class UpdateServer(FileServer):
    """A list of releases with one that is newer than every shell."""

    def __init__(self):
        super().__init__()
        self.files["/"] = json.dumps({"versions": [{"version": "99.0.0"}, {"version": "1.0.0"}]}).encode()


class SnippetServer(FileServer):
    """An index with one snippet and the npm registry that has its package."""

    def __init__(self):
        super().__init__()
        manifest = {"name": "demo-package", "version": "1.2.3", "main": "main.js"}
        archive = io.BytesIO()
        with tarfile.open(fileobj=archive, mode="w:gz") as package:
            for name, text in {"package.json": json.dumps(manifest), "main.js": "globalThis.demo = n => 2 * n;"}.items():
                entry = tarfile.TarInfo(f"package/{name}")
                entry.size = len(text)
                package.addfile(entry, io.BytesIO(text.encode()))
        package = archive.getvalue()
        integrity = "sha512-" + base64.b64encode(hashlib.sha512(package).digest()).decode()
        release = {**manifest, "dist": {"tarball": f"{self.url}/demo.tgz", "integrity": integrity}}
        index = document({
            "indexFileVersion": 1,
            "metadata": {"homepage": "https://example.com/"},
            "index": [{
                "name": "demo-package", "snippetName": "demo", "installSpec": "1", "version": "1.2.3",
                "description": "Doubles a number", "license": "MIT", "readme": "Call demo(n).",
                "errorMatchers": [{"message": "Try running `snippet install demo` first",
                                   "matches": [re.compile(r"\bdemo is not (defined|a function)\b")]}],
            }],
        }.items())
        self.files = {
            "/index": uncompressed_brotli(index),
            "/demo.tgz": package,
            "/demo-package": json.dumps({
                "name": "demo-package", "dist-tags": {"latest": "1.2.3"}, "versions": {"1.2.3": release}}).encode(),
        }

