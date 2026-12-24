// Reads lines and keys from streams, and moves a cursor.
const { Readable, Writable } = require("stream"), readline = require("readline"), promises = require("readline/promises");
module.exports = async print => {
  const w = new Writable({ write(c, e, cb) { print(JSON.stringify(String(c))); cb(); } });
  for (const f of [() => readline.cursorTo(w, 1, 2), () => readline.moveCursor(w, -1, 2), () => readline.clearLine(w, 0), () => readline.clearScreenDown(w)]) print(f());
  const lines = []; for await (const l of readline.createInterface({ input: Readable.from(["a\nb", "c\r\nd"]) })) lines.push(l); print(lines);
  const rl = readline.createInterface({ input: Readable.from(["yes\nno\n"]), output: w, prompt: "p> " }); rl.on("close", () => print("closed"));
  rl.question("ok? ", a => { print("answer", a); rl.prompt(); rl.on("line", l => print("line", l)); });
  await require("events").once(rl, "close");
  const r2 = promises.createInterface({ input: Readable.from(["42\n"]), output: w }); print(await r2.question("n? ")); r2.close();
  const o = new promises.Readline(w); await o.cursorTo(3).clearLine(1).commit();
  const input = new Readable({ read() {} }); readline.emitKeypressEvents(input); input.on("keypress", (s, k) => print(JSON.stringify([s, k]))); input.push("a\x1b[A\x03\x1b[1;5Cé"); await new Promise(r => setTimeout(r, 20));
};
