// The parts of `fs.cpSync()` that Node has in C++.
(function (realm, binding) {
    "use strict";
    const { require } = realm;
    const { Error, Number } = realm.primordials;
    const { dirname, join, resolve, sep } = require("path");

    function fail(code, message) {
        const error = new Error(message);
        error.code = code;
        throw error;
    }
    const kinds = { file: 0o100000, directory: 0o040000, link: 0o120000, socket: 0o140000, pipe: 0o010000 };

    function look(path, follow) {
        const value = (follow ? binding.stat : binding.lstat)(path, true, undefined, false);
        if (value === undefined) return undefined;
        const kind = Number(value[1]) & 0o170000;
        const id = `${value[0]}:${value[7]}`;
        return { id, is: name => kind === kinds[name], same: other => other !== undefined && other.id === id };
    }

    function cpSyncCheckPaths(source, target, dereference, recursive) {
        // This throws the error for a missing source.
        binding[dereference ? "stat" : "lstat"](source, false, undefined, true);
        const from = look(source, dereference), to = look(target, dereference);
        const fromDirectory = from.is("directory");
        if (from.same(to)) fail("ERR_FS_CP_EINVAL", `src and dest cannot be the same ${target}`);
        if (fromDirectory && to !== undefined && !to.is("directory")) {
            fail("ERR_FS_CP_DIR_TO_NON_DIR", `Cannot overwrite non-directory ${target} with directory ${source}`);
        }
        if (!fromDirectory && to?.is("directory")) {
            fail("ERR_FS_CP_NON_DIR_TO_DIR", `Cannot overwrite directory ${target} with non-directory ${source}`);
        }
        if (fromDirectory) {
            let directory = resolve(target);
            for (let parent = dirname(directory); parent !== directory; parent = dirname(directory)) {
                directory = parent;
                if (from.same(look(directory, true))) {
                    fail("ERR_FS_CP_EINVAL", `Cannot copy ${source}${sep} to a subdirectory of self ${target}`);
                }
            }
            if (!recursive) fail("ERR_FS_EISDIR", `Recursive option not enabled, cannot copy a directory: ${source}${sep}`);
        }
        if (from.is("socket")) fail("ERR_FS_CP_SOCKET", `Cannot copy a socket file: ${target}`);
        if (from.is("pipe")) fail("ERR_FS_CP_FIFO_PIPE", `Cannot copy a FIFO pipe: ${target}`);
        const parent = dirname(resolve(target));
        if (look(parent, true) === undefined) binding.mkdir(parent, 0o777, true);
    }

    function keepTimes(source, target) {
        const { atimeMs, mtimeMs } = require("fs").statSync(source);
        binding.utimes(target, atimeMs / 1000, mtimeMs / 1000);
    }

    function cpSyncOverrideFile(source, target, mode, preserveTimestamps) {
        binding.unlink(target);
        binding.copyFile(source, target, mode);
        if (preserveTimestamps) keepTimes(source, target);
    }

    function cpSyncCopyDir(source, target, force, dereference, errorOnExist, verbatimSymlinks, preserveTimestamps) {
        if (look(target, true) === undefined) binding.mkdir(target, 0o777, true);
        for (const name of binding.readdir(source, "utf8", false)) {
            const from = join(source, name), to = join(target, name);
            const kind = look(from, false), existing = look(to, false);
            if (kind.is("directory")) {
                cpSyncCopyDir(from, to, force, dereference, errorOnExist, verbatimSymlinks, preserveTimestamps);
                continue;
            }
            if (existing !== undefined) {
                if (existing.is("directory")) {
                    fail("ERR_FS_CP_NON_DIR_TO_DIR", `Cannot overwrite directory ${to} with non-directory ${from}`);
                }
                if (!force) {
                    if (!errorOnExist) continue;
                    fail("ERR_FS_CP_EEXIST", `[ERR_FS_CP_EEXIST]: Target already exists: cp returned EEXIST (${to} already exists)`);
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
    }

    return { cpSyncCheckPaths, cpSyncOverrideFile, cpSyncCopyDir };
})
