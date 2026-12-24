// `internalBinding('performance')`: clocks, and the histograms of `perf_hooks`.
(function (realm, native) {
    "use strict";
    const { timerFunctions } = realm;
    const { BigInt, BigUint64Array, Float64Array, MathSqrt, Number, ObjectDefineProperty, Uint32Array } = realm.primordials;
    const { now, origin, idleTime, Histogram: NativeHistogram } = native;

    const constants = {
        NODE_PERFORMANCE_GC_MAJOR: 4, NODE_PERFORMANCE_GC_MINOR: 1, NODE_PERFORMANCE_GC_MINOR_MARK_SWEEP: 2,
        NODE_PERFORMANCE_GC_INCREMENTAL: 8, NODE_PERFORMANCE_GC_WEAKCB: 16,
        NODE_PERFORMANCE_GC_FLAGS_NO: 0, NODE_PERFORMANCE_GC_FLAGS_CONSTRUCT_RETAINED: 2,
        NODE_PERFORMANCE_GC_FLAGS_FORCED: 4, NODE_PERFORMANCE_GC_FLAGS_SYNCHRONOUS_PHANTOM_PROCESSING: 8,
        NODE_PERFORMANCE_GC_FLAGS_ALL_AVAILABLE_GARBAGE: 16, NODE_PERFORMANCE_GC_FLAGS_ALL_EXTERNAL_MEMORY: 32,
        NODE_PERFORMANCE_GC_FLAGS_SCHEDULE_IDLE: 64,
    };
    // Scripts can see these in `perf_hooks.constants`, but not list them.
    const hidden = [
        ["ENTRY_TYPE", ["GC", "HTTP", "HTTP2", "NET", "DNS"]],
        ["MILESTONE", ["TIME_ORIGIN_TIMESTAMP", "TIME_ORIGIN", "ENVIRONMENT", "NODE_START", "V8_START", "LOOP_START", "LOOP_EXIT", "BOOTSTRAP_COMPLETE"]],
    ];
    for (const { 0: group, 1: names } of hidden) {
        for (let value = 0; value < names.length; value++) {
            ObjectDefineProperty(constants, `NODE_PERFORMANCE_${group}_${names[value]}`, { __proto__: null, value });
        }
    }
    // In nanoseconds after the engine started, except the origin in microseconds.
    const milestones = new Float64Array(8);
    milestones[constants.NODE_PERFORMANCE_MILESTONE_TIME_ORIGIN_TIMESTAMP] = origin();
    milestones[constants.NODE_PERFORMANCE_MILESTONE_LOOP_EXIT] = -1;
    milestones[constants.NODE_PERFORMANCE_MILESTONE_LOOP_START] = now() * 1e6;
    milestones[constants.NODE_PERFORMANCE_MILESTONE_BOOTSTRAP_COMPLETE] = now() * 1e6;

    const unavailable = method => function () {
        throw new realm.primordials.Error(`Histogram.${method}() is not available in mongo-sh`);
    };

    class Histogram {
        #native;
        #exceeds = 0;
        #resets = 0;
        #previous;
        #options;
        constructor(lowest, highest, figures) {
            this.#options = [Number(lowest), Number(highest), figures];
            this.#native = new NativeHistogram(...this.#options);
        }
        record(value) { if (!this.#native.record(Number(value))) this.#exceeds++; }
        recordCorrected(value, interval) {
            if (!this.#native.recordCorrected(Number(value), Number(interval))) this.#exceeds++;
        }
        recordDelta() {
            const time = now() * 1e6;
            if (this.#previous !== undefined && time > this.#previous) this.record(time - this.#previous);
            this.#previous = time;
        }
        forgetDelta() { this.#previous = undefined; }
        add(other) {
            this.#exceeds += other.#exceeds;
            this.#exceeds += this.#native.add(other.#native);
        }
        subtract(other) {
            this.#native.subtract(other.#native);
            this.#exceeds -= other.#exceeds;
        }
        snapshot() {
            const copy = new Histogram(...this.#options);
            copy.add(this);
            return copy;
        }
        diff(other) {
            const copy = this.snapshot();
            copy.subtract(other);
            return copy;
        }
        reset() {
            this.#native.reset();
            this.#exceeds = 0;
            this.#previous = undefined;
            this.#resets++;
        }
        resetCount() { return this.#resets; }
        count() { return this.#native.count(); }
        countBigInt() { return BigInt(this.count()); }
        // An empty histogram has the smallest possible maximum and the other way around.
        min() { return this.count() === 0 ? 9223372036854776000 : this.#native.min(); }
        minBigInt() { return this.count() === 0 ? 9223372036854775807n : BigInt(this.#native.min()); }
        max() { return this.#native.max(); }
        maxBigInt() { return BigInt(this.max()); }
        mean() { return this.#moment(1); }
        stddev() { return MathSqrt(this.#moment(2)); }
        skewness() { return this.#standardized(3); }
        kurtosis() { return this.stddev() > 0 ? this.#standardized(4) - 3 : 0; }
        #moment(order) { return this.count() === 0 ? NaN : this.#native.moment(order); }
        #standardized(order) {
            const deviation = this.stddev();
            return deviation > 0 ? this.#moment(order) / deviation ** order : 0;
        }
        exceeds() { return this.#exceeds; }
        exceedsBigInt() { return BigInt(this.#exceeds); }
        // These need the `halfLife` option, which is not available.
        ewmaMean() { return 0; }
        ewmaStddev() { return 0; }
        ewmaErrorRate() { return 0; }
        countAt(value) { return this.#native.countAt(value); }
        cdf(value) { return this.count() === 0 ? NaN : this.#native.fractionUpTo(value); }
        percentile(percentile) { return this.#native.percentile(percentile); }
        percentileBigInt(percentile) { return BigInt(this.percentile(percentile)); }
        percentiles(map) { this.#eachPercentile((percentile, value) => map.set(percentile, value)); }
        percentilesBigInt(map) { this.#eachPercentile((percentile, value) => map.set(percentile, BigInt(value))); }
        #eachPercentile(use) {
            if (this.count() === 0) return use(100, 0);
            const steps = this.#native.percentiles();
            for (let index = 0; index < steps.length; index += 2) use(steps[index], steps[index + 1]);
        }
        percentilesAt(map, percentiles) {
            for (let index = 0; index < percentiles.length; index++) {
                map.set(percentiles[index], this.percentile(percentiles[index]));
            }
        }
    }
    for (const name of [
        "meanCI", "export", "ksTest", "welchTest", "mannWhitneyTest", "cohensD", "cliffsD", "linearBuckets", "logBuckets",
        "percentileCI", "qrde",
    ]) {
        Histogram.prototype[name] = unavailable(name);
    }
    Histogram.import = unavailable("import");

    /** Records how late a timer that repeats is. */
    class DelayHistogram extends Histogram {
        #resolution;
        #timer;
        constructor(resolution) {
            super(1, 3.6e12, 3);
            this.#resolution = resolution;
        }
        start() {
            this.forgetDelta();
            this.recordDelta();
            this.#timer = timerFunctions.setInterval(() => this.recordDelta(), this.#resolution);
            this.#timer.unref();
        }
        stop() { timerFunctions.clearInterval(this.#timer); }
    }

    const uvMetricsBuffer = new Float64Array(3);
    return {
        now, constants, milestones, Histogram,
        SlidingWindowHistogram: realm.unavailable("perf_hooks.createSlidingWindowHistogram()"),
        createELDHistogram: resolution => new DelayHistogram(resolution),
        loopIdleTime: idleTime,
        uvMetricsInfo() {}, uvMetricsBuffer, uvMetricsBigIntBuffer: new BigUint64Array(3),
        observerCounts: new Uint32Array(5), setupObservers() {},
        // The engine does not report when it collects garbage.
        installGarbageCollectionTracking() {}, removeGarbageCollectionTracking() {},
        notify(type, entry) {},
    };
})
