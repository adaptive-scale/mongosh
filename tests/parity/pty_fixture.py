"""PTY process ownership and transcript reads shared by shell probes."""

from contextlib import contextmanager
import errno
import fcntl
import os
from pathlib import Path
import pty
import re
import select
import signal
import struct
import termios
import time


ANSI = re.compile(rb"\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07]*\x07)")


class Terminal:
    def __init__(self, pid, fd, home):
        self.pid = pid
        self.fd = fd
        self.home = Path(home)

    @staticmethod
    def _resize(fd, rows, columns):
        fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, columns, 0, 0))

    def resize(self, rows, columns):
        self._resize(self.fd, rows, columns)

    def send(self, value):
        os.write(self.fd, value)

    def _capture(self, pattern, seconds, raw):
        deadline = time.monotonic() + seconds
        output = bytearray()
        while True:
            plain = ANSI.sub(b"", output) if pattern is not None or not raw else None
            if pattern is not None and re.search(pattern, plain):
                return bytes(output) if raw else plain, True
            remaining = deadline - time.monotonic()
            if remaining <= 0 or not select.select([self.fd], [], [], remaining)[0]:
                return bytes(output) if raw else plain, False
            try:
                chunk = os.read(self.fd, 8192)
            except OSError as error:
                if error.errno != errno.EIO:
                    raise
                chunk = b""
            if not chunk:
                if pattern is not None:
                    raise RuntimeError(f"shell exited before terminal output {pattern!r}: {bytes(output)!r}")
                return bytes(output) if raw else plain, True
            output.extend(chunk)

    def read(self, pattern, seconds=4, *, raw=False):
        return self._capture(pattern, seconds, raw)

    def expect(self, pattern, seconds=4, *, raw=False):
        output, matched = self.read(pattern, seconds, raw=raw)
        if not matched:
            raise RuntimeError(f"expected terminal output {pattern!r} was absent: {output!r}")
        return output

    def read_to_end(self, seconds=8):
        output, ended = self._capture(None, seconds, True)
        if not ended:
            raise RuntimeError(f"terminal did not close: {output!r}")
        return output

    def wait(self, seconds=2):
        deadline = time.monotonic() + seconds
        while True:
            pid, status = os.waitpid(self.pid, os.WNOHANG)
            if pid:
                self.pid = None
                return os.waitstatus_to_exitcode(status)
            if time.monotonic() >= deadline:
                raise RuntimeError("shell did not exit after closing its terminal")
            time.sleep(0.01)

    def close(self):
        try:
            if self.pid is not None:
                try:
                    os.kill(self.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                os.waitpid(self.pid, 0)
                self.pid = None
        finally:
            os.close(self.fd)


@contextmanager
def spawn_terminal(args, env, *, size=None):
    pid, fd = pty.fork()
    if pid == 0:
        try:
            if size is not None:
                Terminal._resize(0, *size)
            os.execve(args[0], args, env)
        except OSError as error:
            os.write(2, f"{error}\n".encode())
        finally:
            os._exit(127)
    terminal = Terminal(pid, fd, env["HOME"])
    try:
        yield terminal
    finally:
        terminal.close()
