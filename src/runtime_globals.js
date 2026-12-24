(() => {
    const makeSignal = {};
    const scheduleTimeout = setTimeout;
    const cancelTimeout = clearTimeout;
    const signalAbort = Symbol("abort");
    const SignalRef = WeakRef;
    const dereference = Function.call.bind(SignalRef.prototype.deref);
    const cleanupRegistry = new FinalizationRegistry(cleanup => cleanup());
    const registerCleanup = cleanupRegistry.register.bind(cleanupRegistry);
    const unregisterCleanup = cleanupRegistry.unregister.bind(cleanupRegistry);
    // Signals that can abort by themselves stay alive while someone listens.
    const listened = new Set();
    const hold = listened.add.bind(listened);
    const release = listened.delete.bind(listened);

    function reasonError(name, message, code) {
        const error = new Error(message);
        Object.defineProperties(error, {
            name: { value: name, configurable: true },
            code: { value: code, configurable: true },
        });
        return error;
    }

    class AbortSignal {
        #aborted = false;
        #reason;
        #listeners = [];
        #onabort = null;
        #abortsItself = false;

        constructor(token = undefined) {
            if (token !== makeSignal) throw new TypeError("Illegal constructor");
        }

        static abort(reason = undefined) {
            const signal = new AbortSignal(makeSignal);
            signal[signalAbort](reason);
            return signal;
        }

        static timeout(delay) {
            if (typeof delay !== "number") {
                throw new TypeError('The "delay" argument must be of type number');
            }
            if (!Number.isInteger(delay) || delay < 0 || delay > 0xffffffff) {
                throw new RangeError('The value of "delay" is out of range');
            }
            const signal = new AbortSignal(makeSignal);
            signal.#abortsItself = true;
            const reference = new SignalRef(signal);
            const token = {};
            const timer = scheduleTimeout(() => {
                const target = dereference(reference);
                if (target === undefined) return;
                unregisterCleanup(token);
                target[signalAbort](reasonError("TimeoutError", "The operation was aborted due to timeout", 23));
            }, delay).unref();
            registerCleanup(signal, () => cancelTimeout(timer), token);
            return signal;
        }

        static any(signals) {
            if (!Array.isArray(signals)) {
                throw new TypeError('The "signals" argument must be an array of AbortSignal instances');
            }
            const inputs = [...new Set(signals)];
            if (inputs.some(signal => !(signal instanceof AbortSignal))) {
                throw new TypeError('The "signals" argument must be an array of AbortSignal instances');
            }
            const combined = new AbortSignal(makeSignal);
            for (const signal of inputs) {
                if (signal.aborted) {
                    combined[signalAbort](signal.reason);
                    return combined;
                }
            }
            combined.#abortsItself = true;
            const reference = new SignalRef(combined);
            const token = {};
            const unlink = () => {
                for (const input of inputs) {
                    input.#listeners = input.#listeners.filter(entry => entry.listener !== abort);
                }
            };
            function abort() {
                const target = dereference(reference);
                unlink();
                if (target === undefined) return;
                unregisterCleanup(token);
                target[signalAbort](this.#reason);
            }
            for (const input of inputs) {
                input.#listeners.push({ listener: abort, capture: false, once: false, internal: true });
            }
            // Hold the inputs while this signal is live without letting them retain it.
            registerCleanup(combined, unlink, token);
            return combined;
        }

        get aborted() { return this.#aborted; }
        get reason() { return this.#reason; }
        get onabort() { return this.#onabort; }
        set onabort(listener) {
            this.removeEventListener("abort", this.#onabort);
            this.#onabort = typeof listener === "function" ? listener : null;
            this.addEventListener("abort", this.#onabort);
        }
        get [Symbol.toStringTag]() { return "AbortSignal"; }

        throwIfAborted() {
            if (this.#aborted) throw this.#reason;
        }

        addEventListener(type, listener, options) {
            if (type !== "abort" || listener == null) return;
            const capture = typeof options === "boolean" ? options : Boolean(options?.capture);
            if (!this.#listeners.some(entry => entry.listener === listener && entry.capture === capture)) {
                this.#listeners.push({ listener, capture, once: Boolean(options?.once) });
                if (this.#abortsItself && !this.#aborted) hold(this);
            }
        }

        removeEventListener(type, listener, options) {
            if (type !== "abort") return;
            const capture = typeof options === "boolean" ? options : Boolean(options?.capture);
            const index = this.#listeners.findIndex(entry => entry.listener === listener && entry.capture === capture);
            if (index >= 0) this.#listeners.splice(index, 1);
            if (this.#listeners.every(entry => entry.internal)) release(this);
        }

        [signalAbort](reason) {
            if (this.#aborted) return;
            this.#aborted = true;
            release(this);
            this.#reason = reason === undefined ? reasonError("AbortError", "This operation was aborted", 20) : reason;
            const event = { type: "abort", target: this, currentTarget: this, defaultPrevented: false };
            for (const entry of this.#listeners.slice()) {
                if (!this.#listeners.includes(entry)) continue;
                if (entry.once) this.removeEventListener("abort", entry.listener, entry.capture);
                try {
                    if (typeof entry.listener === "function") entry.listener.call(this, event);
                    else entry.listener.handleEvent?.(event);
                } catch (error) {
                    process.nextTick(() => { throw error; });
                }
            }
        }
    }

    class AbortController {
        #signal = new AbortSignal(makeSignal);
        get signal() { return this.#signal; }
        get [Symbol.toStringTag]() { return "AbortController"; }
        abort(reason = undefined) { this.#signal[signalAbort](reason); }
    }

    Object.defineProperties(globalThis, {
        AbortController: { value: AbortController, writable: true, configurable: true },
        AbortSignal: { value: AbortSignal, writable: true, configurable: true },
    });
})();
