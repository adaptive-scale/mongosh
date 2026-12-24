"""Scripts that use `readline` and `tty` streams, with the exact output of mongosh."""

from pathlib import Path

from pty_fixture import spawn_terminal
from terminal_checks import Check, environment


INTERFACE = 'const rl = require("readline").createInterface({ input: process.stdin, output: process.stdout });'


def script(source, *steps, output):
    """Run a script, type each answer after the text it waits for, and compare what appears."""
    def run(binary, home, _uri):
        path = Path(home, "script.js")
        path.write_text(source, encoding="utf-8")
        with spawn_terminal([binary, "--nodb", "--quiet", str(path)], environment(home), size=(24, 80)) as terminal:
            seen = b""
            for awaited, answer in steps:
                seen += terminal.expect(awaited, seconds=20, raw=True)
                terminal.send(answer)
            seen += terminal.read_to_end(20)
            return terminal.wait() == 0 and seen.split(b"\x07", 1)[1].rsplit(b"\x1b]0;", 1)[0] == output
    return run


CHECKS = [
    Check("readline questions", script(
        INTERFACE + """
        rl.question("name? ", name => {
            print(JSON.stringify(name));
            rl.question("again? ", answer => { print(answer); rl.close(); });
        });""",
        (rb"name\? ", b"bobb\x7f\x01x\r"), (rb"again\? ", b"zz\n"),
        output=b'\x1b[1G\x1b[0Jname? \x1b[7Gbobb\x1b[1G\x1b[0Jname? bob\x1b[10G\x1b[3Dx\x1b[3C\r\r\n"xbob"\r\n'
               b"\x1b[1G\x1b[0Jagain? \x1b[8Gzz\r\r\nzz\r\n")),
    Check("readline interrupt", script(
        INTERFACE + """
        rl.on("SIGINT", () => { print("interrupted"); rl.close(); });
        rl.on("close", () => print("closed"));
        rl.prompt();""",
        (rb"> ", b"ab\x03"),
        output=b"\x1b[1G\x1b[0J> \x1b[3Gabinterrupted\r\nclosed\r\n")),
    Check("terminal input in raw mode", script(
        """
        const input = process.stdin;
        input.setRawMode(true);
        print("ready", input.isRaw);
        input.on("data", data => {
            print(JSON.stringify(String(data)));
            if (String(data) !== "q") return;
            input.setRawMode(false);
            input.pause();
            print(input.isRaw);
        });""",
        (rb"ready true\r\n", b"\x1b[A"), (rb'A"\r\n', b"q"),
        output=b'ready true\r\n"\\u001b[A"\r\n"q"\r\nfalse\r\n')),
    Check("terminal input by line", script(
        """
        process.stdin.setEncoding("utf8");
        process.stdin.once("data", line => { print(JSON.stringify(line)); process.stdin.pause(); });
        print("ready");""",
        (rb"ready\r\n", "line é\n".encode()),
        output='ready\r\nline é\r\n"line é\\n"\r\n'.encode())),
    Check("terminal output", script(
        """
        const tty = require("tty"), output = process.stdout;
        print(output instanceof tty.WriteStream, output.columns, output.rows, output.getWindowSize(), output.fd);
        output.write("abc"); output.cursorTo(0); output.clearLine(0); output.write("x\\n", () => print("written"));
        const other = new tty.WriteStream(1);
        print(other.columns, other.isTTY, other.hasColors(), process.stderr.isTTY);""",
        output=b"true 80 24 [ 80, 24 ] 1\r\nabc\x1b[1G\x1b[2Kx\r\n80 true false true\r\nwritten\r\n")),
]
