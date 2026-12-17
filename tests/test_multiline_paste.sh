#!/bin/bash
# Tests for pasting multi-line input into the interactive shell
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "${SCRIPT_DIR}/helpers.sh"

print_header "Multi-line Paste Tests"

# Paste a statement into a terminal the way a web terminal does when it does not
# use bracketed paste: the whole text in one write, lines ending in \r. The
# statement is longer than the line editor's 1 KiB read buffer, so the shell
# reads it in several chunks and needs several continuation prompts.
# Usage: paste_into_shell <text> [shell args...]
paste_into_shell() {
    local text="$1"
    shift
    python3 - "$text" "${MONGOSH}" "$@" <<'PY'
import fcntl, os, pty, select, signal, sys, time

text, argv = sys.argv[1], sys.argv[2:]
pid, fd = pty.fork()
if pid == 0:
    os.environ["TERM"] = "xterm-256color"
    os.execv(argv[0], argv)
fcntl.fcntl(fd, fcntl.F_SETFL, fcntl.fcntl(fd, fcntl.F_GETFL) | os.O_NONBLOCK)

out = b""

def pump(pending=b"", until=None, timeout=10):
    """Write pending input while reading output, so neither side blocks."""
    global out
    deadline = time.time() + timeout
    while time.time() < deadline:
        if not pending and until is not None and until in out:
            return True
        ready, writable, _ = select.select([fd], [fd] if pending else [], [], 0.1)
        if ready:
            try:
                data = os.read(fd, 65536)
            except BlockingIOError:
                data = None
            except OSError:
                return until is not None and until in out
            if data == b"":
                return until is not None and until in out
            if data:
                out += data
                # Answer cursor position requests like a terminal would.
                if b"\x1b[6n" in data:
                    pending += b"\x1b[1;1R"
        if writable and pending:
            try:
                pending = pending[os.write(fd, pending):]
            except BlockingIOError:
                pass
    return until is not None and until in out

pump(until=b"> ")
pump(text.replace("\n", "\r").encode(), until=b"PASTE_DONE")
pump(b".exit\r", timeout=2)
# A shell still waiting for the rest of a statement does not exit: kill it.
for _ in range(30):
    if os.waitpid(pid, os.WNOHANG)[0]:
        break
    time.sleep(0.1)
else:
    os.kill(pid, signal.SIGKILL)
    os.waitpid(pid, 0)
sys.stdout.write(out.decode("utf-8", "replace"))
PY
}

# macOS caps a terminal's input queue at 1 KiB (MAX_INPUT), and a paste that
# arrives while the shell is between two readline calls overflows it, so the
# test fails there with or without the fix. Endpoints run on Linux.
if [ "$(uname -s)" = "Darwin" ]; then
    echo "  SKIP pasting into a PTY needs Linux (macOS terminal input is capped at 1 KiB)"
    print_summary
    exit $?
fi

# ──────────────────────────────────────────────
print_group "Statement longer than one read"
# ──────────────────────────────────────────────
paste='const pasted = [
'
for i in $(seq -w 1 60); do
    paste+="  { name: \"item ${i}\", label: \"pasted line ${i}\", value: $((10#$i)) },
"
done
paste+='];
print("total=" + pasted.reduce((sum, item) => sum + item.value, 0) + " " + ["PASTE", "DONE"].join("_"));
'
[ "${#paste}" -gt 2048 ] || { echo "paste fixture is too short to span reads"; exit 1; }

output=$(paste_into_shell "$paste" --nodb --quiet)
assert_contains "$output" "total=1830 PASTE_DONE" "a pasted statement spanning several reads runs whole"
assert_not_contains "$output" "SyntaxError" "no part of the pasted statement is lost"

print_summary
exit $?
