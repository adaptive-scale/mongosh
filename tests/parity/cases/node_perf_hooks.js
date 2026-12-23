// parity: nodb cwd=node/files
const p = require("perf_hooks"); print(Object.keys(p), p.constants, p.constants.NODE_PERFORMANCE_ENTRY_TYPE_DNS, performance === p.performance)
###
print(["Performance", "PerformanceEntry", "PerformanceMark", "PerformanceMeasure", "PerformanceObserver", "PerformanceObserverEntryList", "PerformanceResourceTiming"].map(n => `${n} ${typeof globalThis[n]} ${globalThis[n] === require("perf_hooks")[n]} ${Object.getOwnPropertyDescriptor(globalThis, n)?.enumerable}`))
###
const h = require("perf_hooks").createHistogram(); for (let i = 1; i <= 1000; i++) h.record(i * 37); print(h.min, h.max, h.mean, h.stddev.toFixed(6), h.skewness.toFixed(9), h.kurtosis.toFixed(9), h.count, h.exceeds, h.percentiles, h.percentile(50), h.percentile(99), h.cdf(18500), h.countAt(37), h.minBigInt, h.maxBigInt, h.percentilesAt([90, 50]))
###
const { createHistogram } = require("perf_hooks"); const a = createHistogram(), b = createHistogram({ lowest: 1, highest: 1000, figures: 2 }); a.recordCorrected(1000, 100); b.record(5); b.record(5000); print(a.count, b.count, b.exceeds, b.max, b.toJSON()); b.reset(); print(b); a.add(b); print(a.count, a.snapshot().count, a.diff(a).count); a.recordDelta(); a.recordDelta(); print(a.count)
###
const p = require("perf_hooks"), h = p.createHistogram(); for (const f of [() => h.record(0), () => h.record("x"), () => new p.Performance(), () => h.percentile(0), () => p.createHistogram({ figures: 9 }), () => performance.measure("m", "none"), () => performance.mark()]) try { f() } catch (e) { print(e.name, e.code, e.message) }
###
performance.mark("a", { detail: { x: 1 } }); performance.mark("b", { startTime: 1e6 }); const m = performance.measure("a-b", { start: 5, end: 25, detail: 3 }); print(m.name, m.duration, m.startTime, m.entryType, m.detail, performance.getEntriesByType("mark").map(e => e.name), performance.getEntriesByName("a")[0].detail); performance.clearMarks("a"); print(performance.getEntries().map(e => e.name))
###
print(Object.keys(performance.toJSON()), Object.keys(performance.toJSON().nodeTiming), Math.abs(performance.timeOrigin + performance.now() - Date.now()) < 50, performance.nodeTiming.loopExit)
###
const { PerformanceObserver } = require("perf_hooks"); const f = performance.timerify(Function("a", "return a * 2")); const o = new PerformanceObserver(list => { print(list.getEntries().map(e => [e.entryType, e.name, typeof e.duration])); o.disconnect() }); o.observe({ entryTypes: ["mark", "measure", "function"] }); performance.mark("seen"); const doubled = f(4); performance.measure("since", "seen"); new Promise(done => setTimeout(done, 50)).then(() => print(doubled, PerformanceObserver.supportedEntryTypes))
###
const d = require("perf_hooks").monitorEventLoopDelay({ resolution: 5 }); const first = d.enable(), second = d.enable(); new Promise(done => setTimeout(done, 80)).then(() => print(first, second, d.disable(), d.disable(), d.count > 3, d.min > 3e6, d.mean > 4e6 && d.mean < 4e7))
