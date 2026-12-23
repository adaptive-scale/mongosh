// `internalBinding('fs_dir')`: the entries of a directory.
(function (realm) {
    "use strict";
    const { process, perIsolateSymbols, internalBinding } = realm;
    const { ArrayPrototypePush, PromisePrototypeThen } = realm.primordials;

    const { opendir } = internalBinding("fs");
    const { fs_use_promises_symbol: kUsePromises } = perIsolateSymbols;
    // All entries are read when the directory is opened.
    class DirHandle {
        #entries;
        constructor([names, types]) {
            this.#entries = [];
            for (let index = 0; index < names.length; index++) {
                ArrayPrototypePush(this.#entries, names[index], types[index]);
            }
        }
        read(encoding, size, request) {
            const entries = this.#entries.length === 0 ? null : this.#entries;
            this.#entries = [];
            if (request === undefined) return entries;
            process.nextTick(() => request.oncomplete(null, entries));
        }
        close(request) {
            if (request !== undefined) process.nextTick(() => request.oncomplete(null));
        }
    }
    return {
        opendir(path, encoding, request) {
            if (request === kUsePromises) {
                return PromisePrototypeThen(opendir(path, encoding, request), entries => new DirHandle(entries));
            }
            opendir(path, encoding, {
                oncomplete(error, entries) { request.oncomplete(error, error ? undefined : new DirHandle(entries)); },
            });
        },
        opendirSync: path => new DirHandle(opendir(path, "utf8")),
    };
})
