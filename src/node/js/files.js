// The JavaScript parts of the bindings for files and directories.
(function (realm) {
    "use strict";
    const { unavailable, process, perIsolateSymbols, internalBinding, require: requireBuiltin } = realm;
    const {
        ArrayPrototypeIncludes, ArrayPrototypePush, BigInt64Array, Error, Float64Array, Number, Promise,
        PromisePrototypeThen,
    } = realm.primordials;

    return {
        fs({ run, submit }) {
            const { fs_use_promises_symbol: kUsePromises } = perIsolateSymbols;
            // The position of the request in the arguments of each operation.
            const operations = {
                __proto__: null, access: 2, open: 3, close: 1, read: 5, readBuffers: 3, writeBuffer: 5, writeBuffers: 3,
                writeString: 4, rename: 2, ftruncate: 2, fsync: 1, fdatasync: 1, rmdir: 1, unlink: 1, mkdir: 3,
                mkdtemp: 2, readdir: 3, opendir: 2, stat: 2, lstat: 2, fstat: 2, statfs: 2, readlink: 2, realpath: 2, symlink: 3,
                link: 2, copyFile: 3, chmod: 2, fchmod: 2, chown: 3, lchown: 3, fchown: 3, utimes: 3, lutimes: 3,
                futimes: 3, existsSync: -1, readFileUtf8: -1, writeFileUtf8: -1, rmSync: -1, internalModuleStat: -1,
            };
            // Node checks the descriptor of these in native code.
            const descriptorOperations = ["close", "fsync", "fdatasync", "fstat", "ftruncate", "fchmod", "fchown", "futimes"];
            const binding = { kUsePromises, kFsStatsFieldsNumber: 18 };
            for (const name in operations) {
                const position = operations[name];
                const takesDescriptor = ArrayPrototypeIncludes(descriptorOperations, name);
                binding[name] = (...args) => {
                    if (takesDescriptor) requireBuiltin("internal/fs/utils").getValidatedFd(args[0]);
                    const request = position < 0 ? undefined : args[position];
                    if (request === undefined) {
                        const { error, value } = run(name, args);
                        if (error === undefined) return value;
                        // Callers of these two read the error from an object that they pass last.
                        const context = name === "writeBuffer" || name === "writeString" ? args[position + 1] : undefined;
                        if (context === undefined) throw error;
                        context.errno = error.errno;
                        context.code = error.code;
                        context.syscall = error.syscall;
                        return undefined;
                    }
                    args[position] = undefined;
                    if (request === kUsePromises) {
                        return new Promise((resolve, reject) => {
                            submit(name, args, (error, value) => error === null ? resolve(value) : reject(error));
                        });
                    }
                    submit(name, args, (error, value) => {
                        if (value === undefined) request.oncomplete(error);
                        else request.oncomplete(error, value);
                    });
                };
            }
            class FSReqCallback {
                constructor(bigint) { this.bigint = bigint; }
            }
            class FileHandle {
                constructor(fd) { this.fd = fd; }
                getAsyncId() { return 0; }
                close() {
                    const fd = this.fd;
                    this.fd = -1;
                    return binding.close(fd, kUsePromises);
                }
                releaseFD() {
                    const fd = this.fd;
                    this.fd = -1;
                    return fd;
                }
            }
            // Copying directories. Node does these steps in C++.
            const failCopy = (code, message) => {
                const error = new Error(message);
                error.code = code;
                throw error;
            };
            const kinds = { file: 0o100000, directory: 0o040000, link: 0o120000, socket: 0o140000, pipe: 0o010000 };
            function look(path, follow) {
                const { error, value } = run(follow ? "stat" : "lstat", [path, true, undefined, true]);
                if (error !== undefined && error.code !== "ENOENT") throw error;
                if (!value) return undefined;
                const kind = Number(value[1]) & 0o170000;
                const id = `${value[0]}:${value[7]}`;
                return { id, is: name => kind === kinds[name], same: other => other !== undefined && other.id === id };
            }
            const pathModule = () => requireBuiltin("path");
            binding.cpSyncCheckPaths = (source, target, dereference, recursive) => {
                const { dirname, resolve, sep } = pathModule();
                // This throws the error for a missing source.
                binding[dereference ? "stat" : "lstat"](source, false, undefined, true);
                const from = look(source, dereference), to = look(target, dereference);
                const fromDirectory = from.is("directory");
                if (from.same(to)) failCopy("ERR_FS_CP_EINVAL", `src and dest cannot be the same ${target}`);
                if (fromDirectory && to !== undefined && !to.is("directory")) {
                    failCopy("ERR_FS_CP_DIR_TO_NON_DIR", `Cannot overwrite non-directory ${target} with directory ${source}`);
                }
                if (!fromDirectory && to?.is("directory")) {
                    failCopy("ERR_FS_CP_NON_DIR_TO_DIR", `Cannot overwrite directory ${target} with non-directory ${source}`);
                }
                if (fromDirectory) {
                    let directory = resolve(target);
                    for (let parent = dirname(directory); parent !== directory; parent = dirname(directory)) {
                        directory = parent;
                        if (from.same(look(directory, true))) {
                            failCopy("ERR_FS_CP_EINVAL", `Cannot copy ${source}${sep} to a subdirectory of self ${target}`);
                        }
                    }
                    if (!recursive) failCopy("ERR_FS_EISDIR", `Recursive option not enabled, cannot copy a directory: ${source}${sep}`);
                }
                if (from.is("socket")) failCopy("ERR_FS_CP_SOCKET", `Cannot copy a socket file: ${target}`);
                if (from.is("pipe")) failCopy("ERR_FS_CP_FIFO_PIPE", `Cannot copy a FIFO pipe: ${target}`);
                const parent = dirname(resolve(target));
                if (look(parent, true) === undefined) binding.mkdir(parent, 0o777, true);
            };
            const keepTimes = (source, target) => {
                const { atimeMs, mtimeMs } = requireBuiltin("fs").statSync(source);
                binding.utimes(target, atimeMs / 1000, mtimeMs / 1000);
            };
            binding.cpSyncOverrideFile = (source, target, mode, preserveTimestamps) => {
                binding.unlink(target);
                binding.copyFile(source, target, mode);
                if (preserveTimestamps) keepTimes(source, target);
            };
            binding.cpSyncCopyDir = (source, target, force, dereference, errorOnExist, verbatimSymlinks, preserveTimestamps) => {
                const { dirname, join, resolve } = pathModule();
                if (look(target, true) === undefined) binding.mkdir(target, 0o777, true);
                for (const name of binding.readdir(source, "utf8", false)) {
                    const from = join(source, name), to = join(target, name);
                    const kind = look(from, false), existing = look(to, false);
                    if (kind.is("directory")) {
                        binding.cpSyncCopyDir(from, to, force, dereference, errorOnExist, verbatimSymlinks, preserveTimestamps);
                        continue;
                    }
                    if (existing !== undefined) {
                        if (existing.is("directory")) {
                            failCopy("ERR_FS_CP_NON_DIR_TO_DIR", `Cannot overwrite directory ${to} with non-directory ${from}`);
                        }
                        if (!force) {
                            if (!errorOnExist) continue;
                            failCopy("ERR_FS_CP_EEXIST", `[ERR_FS_CP_EEXIST]: Target already exists: cp returned EEXIST (${to} already exists)`);
                        }
                        binding.unlink(to);
                    }
                    if (kind.is("link")) {
                        const link = binding.readlink(from, "utf8");
                        const directory = binding.internalModuleStat(from) === 1;
                        binding.symlink(verbatimSymlinks ? link : resolve(dirname(from), link), to, directory ? 1 : 0);
                    } else if (kind.is("file")) {
                        binding.copyFile(from, to, 0);
                        if (preserveTimestamps) keepTimes(from, to);
                    }
                }
            };
            binding.openFileHandle = (path, flags, mode, request) =>
                PromisePrototypeThen(binding.open(path, flags, mode, request), fd => new FileHandle(fd));
            return {
                ...binding, FSReqCallback, FileHandle, StatWatcher: unavailable("fs.watchFile()"),
                statValues: new Float64Array(36), bigintStatValues: new BigInt64Array(36),
            };
        },
        fs_dir() {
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
        },
        fs_event_wrap: () => ({ FSEvent: unavailable("fs.watch()") }),
    };
})
