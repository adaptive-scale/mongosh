// `internalBinding('process_methods')`.
(function (realm, native) {
    "use strict";
    const { process, internalBinding } = realm;
    const { BigInt, BigUint64Array, ObjectKeys, Uint32Array } = realm.primordials;
    const { time, memory, resources, changeDirectory } = native;

    // Node's wrappers read the results from these arrays.
    const hrtimeBuffer = new Uint32Array(3);
    const wholeTime = new BigUint64Array(hrtimeBuffer.buffer, 0, 1);
    const fill = (target, values) => { for (let index = 0; index < target.length; index++) target[index] = values[index]; };
    return {
        hrtimeBuffer,
        hrtime() {
            const { 0: seconds, 1: nanoseconds } = time();
            hrtimeBuffer[0] = seconds / 0x100000000;
            hrtimeBuffer[1] = seconds;
            hrtimeBuffer[2] = nanoseconds;
        },
        hrtimeBigInt() {
            const { 0: seconds, 1: nanoseconds } = time();
            wholeTime[0] = BigInt(seconds) * 1000000000n + BigInt(nanoseconds);
        },
        cpuUsage: target => fill(target, resources()),
        resourceUsage: target => fill(target, resources()),
        memoryUsage: target => fill(target, memory()),
        rss: () => memory()[0],
        loadEnvFile(path = ".env") {
            const variables = internalBinding("util").parseEnv(internalBinding("fs").readFileUtf8(path, 0));
            for (const name of ObjectKeys(variables)) process.env[name] ??= variables[name];
        },
        chdir(directory) {
            const error = changeDirectory(directory);
            if (error !== undefined) throw error;
        },
    };
})
