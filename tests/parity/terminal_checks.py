"""Shared parts of the terminal probes: starting a shell and describing a check."""

from contextlib import contextmanager
from dataclasses import dataclass
import os
from pathlib import Path
from typing import Callable

from pty_fixture import spawn_terminal


DIRECTORY = Path(__file__).resolve().parent
PROMPT = rb"(?:^|[\r\n])[ ]*> "


@dataclass(frozen=True)
class Check:
    """A probe called with the shell binary, a private home and the server URI."""

    label: str
    probe: Callable
    server: bool = False


def environment(home):
    return {**os.environ, "HOME": str(home), "TERM": "xterm", "NO_COLOR": "1"}


@contextmanager
def open_shell(binary, home, *, uri=None, prompt=None, color=False):
    env = environment(home)
    if color:
        env.pop("NO_COLOR", None)
        env["FORCE_COLOR"] = "1"
    if prompt is None:
        prompt = PROMPT if uri is None else rb"(?:^|[\r\n])[^\r\n]*> "
    with spawn_terminal([binary, uri or "--nodb", "--quiet"], env, size=(24, 120)) as terminal:
        terminal.expect(prompt, seconds=20)
        yield terminal


def in_terminal(probe):
    """Adapt a probe that only needs an open terminal."""
    def run(binary, home, uri):
        with open_shell(binary, home, uri=uri) as terminal:
            return probe(terminal)
    return run


def settle(terminal, seconds=0.4):
    """Read until the terminal has been quiet for a while."""
    output = b""
    while chunk := terminal.read(None, seconds)[0]:
        output += chunk
    return output
