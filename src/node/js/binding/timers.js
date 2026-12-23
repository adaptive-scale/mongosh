// `internalBinding('timers')`: Node's timers wait on one timer of the shell.
(function (realm) {
    "use strict";
    const { internalBinding, timerFunctions, require: requireBuiltin } = realm;
    const { Int32Array, MathAbs, MathMax, MathTrunc, Uint32Array } = realm.primordials;

    const { now } = internalBinding("performance");
    const immediateInfo = new Uint32Array(3);
    let timer, referenced = false, immediate, callbacks;
    const getCallbacks = () => callbacks ??= requireBuiltin("internal/timers").getTimerCallbacks(() => {});
    const getLibuvNow = () => MathTrunc(now());
    function scheduleTimer(delay) {
        timerFunctions.clearTimeout(timer);
        timer = timerFunctions.setTimeout(() => {
            timer = undefined;
            const next = getCallbacks().processTimers(getLibuvNow());
            if (next !== 0) scheduleTimer(MathAbs(next) - getLibuvNow());
        }, MathMax(delay, 1));
        if (!referenced) timer.unref();
    }
    function scheduleImmediate() {
        immediate ??= timerFunctions.setImmediate(() => {
            immediate = undefined;
            try {
                getCallbacks().processImmediate();
            } finally {
                if (immediateInfo[0] > 0) scheduleImmediate();
            }
        });
    }
    return {
        immediateInfo, timeoutInfo: new Int32Array(1), getLibuvNow, scheduleTimer,
        toggleTimerRef(value) {
            referenced = value;
            if (value) timer?.ref();
            else timer?.unref();
        },
        toggleImmediateRef(value) { if (value) scheduleImmediate(); },
    };
})
