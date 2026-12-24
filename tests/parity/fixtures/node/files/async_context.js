// Shows the values of two stores in callbacks of every kind.
const { AsyncLocalStorage, AsyncResource } = require("async_hooks");
const fs = require("fs"), zlib = require("zlib"), crypto = require("crypto"), { EventEmitter } = require("events");
const als = new AsyncLocalStorage(), other = new AsyncLocalStorage({ name: "other", defaultValue: 7 });
const out = [];
const see = label => out.push(`${label} ${als.getStore()} ${other.getStore()}`);
module.exports = async print => {
  see("start");
  const work = [];
  const cb = (label, start) => work.push(new Promise(resolve => start(() => { see(label); resolve(); })));
  for (const id of [1, 2]) als.run(id, () => other.run("o" + id, () => {
    cb("timeout" + id, setTimeout);
    cb("immediate" + id, setImmediate);
    cb("tick" + id, process.nextTick);
    cb("microtask" + id, queueMicrotask);
    cb("then" + id, f => Promise.resolve().then(f));
    cb("pending then" + id, f => new Promise(r => setTimeout(r, 5)).then(f));
    cb("reject" + id, f => Promise.reject(1).catch(f));
    cb("finally" + id, f => Promise.resolve().finally(f));
    cb("thenable" + id, f => Promise.resolve({ then(r) { see("in thenable" + id); r(); } }).then(f));
    cb("fs" + id, f => fs.readFile("/dev/null", f));
    cb("zlib" + id, f => zlib.gzip("x", f));
    cb("random" + id, f => crypto.randomBytes(4, f));
    cb("interval" + id, f => { let n = 0; const t = setInterval(() => { if (++n === 2) { clearInterval(t); f(); } }, 1); });
    work.push((async () => {
      see("async" + id); await null; see("await" + id); await new Promise(r => setTimeout(r, 3)); see("await timer" + id);
      for await (const x of (async function* () { yield 1; await null; see("generator" + id); yield 2; })()) see("for await" + id + x);
      try { await Promise.reject(1); } catch { see("await reject" + id); }
      als.enterWith("entered" + id); await fs.promises.stat("/"); see("enterWith" + id);
    })());
  }));
  see("outside");
  await Promise.all(work);
  see("after");
  const snapshot = als.run("snap", () => AsyncLocalStorage.snapshot());
  snapshot(() => see("snapshot"));
  const bound = als.run("bound", () => AsyncLocalStorage.bind(function (a) { see("bind " + a + this?.t); }));
  bound.call({ t: 9 }, 1);
  const e = new EventEmitter(); als.run("emit", () => e.on("x", AsyncResource.bind(() => see("event")))); e.emit("x");
  als.run(1, () => { als.exit(() => see("exit")); see("back"); });
  try { als.run(2, () => { throw new Error("x"); }); } catch { see("throw"); }
  { const scope = als.withScope("scope"); see("scope"); scope.dispose(); see("disposed"); }
  als.enterWith(1); als.disable(); see("disabled");
  print(out.sort().join("\n")); print(other.name, JSON.stringify(als.name));
};
