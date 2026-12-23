// The CommonJS loader for scripts. It has the shape of Node's own loader, but
// leaves resolution to Rust.
(function (native, node, process) {
    "use strict";
    const { require: internalRequire, requirePublic, isPublic, primordials } = node;
    const {
        ArrayIsArray, ArrayPrototypeIncludes, ArrayPrototypeIndexOf, ArrayPrototypeJoin, ArrayPrototypePush,
        ArrayPrototypeSlice, ArrayPrototypeSplice, Error, JSONParse, ObjectAssign, ObjectDefineProperty,
        ReflectApply, StringPrototypeCharCodeAt, StringPrototypeEndsWith,
        StringPrototypeSlice, StringPrototypeStartsWith,
    } = primordials;
    const path = internalRequire("path");
    const { codes } = internalRequire("internal/errors");
    const { validateString } = internalRequire("internal/validators");
    const isWindows = process.platform === "win32";

    const parents = new primordials.SafeWeakMap();
    // The ES modules that `require()` is loading. They have no exports yet.
    const loadingModules = new primordials.SafeSet();
    let depth = 0;

    function Module(id = "", parent) {
        this.id = id;
        this.path = path.dirname(id);
        own(this, "exports", {});
        parents.set(this, parent);
        if (parent) addChild(parent, this);
        this.filename = null;
        this.loaded = false;
        this.children = [];
    }

    function own(object, key, value) {
        ObjectDefineProperty(object, key, { __proto__: null, value, writable: true, enumerable: true, configurable: true });
    }

    function addChild(parent, child) {
        const children = parent?.children;
        if (ArrayIsArray(children) && !ArrayPrototypeIncludes(children, child)) ArrayPrototypePush(children, child);
    }

    Module._cache = { __proto__: null };
    Module._extensions = { __proto__: null };
    Module._pathCache = { __proto__: null };
    Module.globalPaths = [];
    Module.builtinModules = native.builtinModules;
    const isKnown = id => ArrayPrototypeIncludes(native.builtinModules, id);
    Module.isBuiltin = function isBuiltin(id) {
        if (typeof id !== "string") return false;
        // Newer modules need the scheme, and are listed with it.
        return isKnown(id) || (StringPrototypeStartsWith(id, "node:") && isKnown(StringPrototypeSlice(id, 5)));
    };

    /** The id of a builtin for a request, or undefined when it names a file or package. */
    function builtinId(request) {
        if (Module.isBuiltin(request)) {
            return StringPrototypeStartsWith(request, "node:") ? StringPrototypeSlice(request, 5) : request;
        }
        if (StringPrototypeStartsWith(request, "node:")) throw new codes.ERR_UNKNOWN_BUILTIN_MODULE(request);
        return undefined;
    }

    function loadBuiltin(id) {
        if (isPublic(id)) return requirePublic(id);
        const error = new Error(`The Node.js module '${id}' is not available in mongo-sh`);
        error.code = "ERR_UNSUPPORTED_BUILTIN_MODULE";
        throw error;
    }

    function isRelative(request) {
        if (StringPrototypeCharCodeAt(request, 0) !== 46) return false;
        const second = request[1], third = request[2];
        const separates = character => character === undefined || character === "/" || (isWindows && character === "\\");
        return separates(second) || (second === "." && separates(third));
    }

    Module._nodeModulePaths = from => {
        const paths = [];
        for (let directory = path.resolve(from); ; directory = path.dirname(directory)) {
            if (path.basename(directory) !== "node_modules") ArrayPrototypePush(paths, path.join(directory, "node_modules"));
            if (directory === path.dirname(directory)) return paths;
        }
    };

    Module._resolveLookupPaths = (request, parent) => {
        if (Module.isBuiltin(request)) return null;
        if (isRelative(request)) return [parent?.filename ? path.dirname(parent.filename) : "."];
        const paths = ArrayPrototypeSlice(parent?.paths ?? []);
        for (const entry of native.globalPaths()) ArrayPrototypePush(paths, entry);
        return paths.length > 0 ? paths : null;
    };

    function notFound(request, parent) {
        const requireStack = [];
        for (let module = parent; module; module = parents.get(module)) {
            ArrayPrototypePush(requireStack, module.filename || module.id);
        }
        let message = `Cannot find module '${request}'`;
        if (requireStack.length > 0) message += `\nRequire stack:\n- ${ArrayPrototypeJoin(requireStack, "\n- ")}`;
        const error = new Error(message);
        own(error, "code", "MODULE_NOT_FOUND");
        own(error, "requireStack", requireStack);
        return error;
    }

    /** The error for a broken package, or undefined when nothing was found. */
    function packageError({ code, directory, subpath, target, path: file }, request, base) {
        switch (code) {
            case "ERR_PACKAGE_PATH_NOT_EXPORTED":
                return new codes.ERR_PACKAGE_PATH_NOT_EXPORTED(directory + path.sep, subpath, base);
            case "ERR_PACKAGE_IMPORT_NOT_DEFINED":
                return new codes.ERR_PACKAGE_IMPORT_NOT_DEFINED(request, directory + path.sep, base);
            case "ERR_INVALID_PACKAGE_TARGET":
                return new codes.ERR_INVALID_PACKAGE_TARGET(directory + path.sep, subpath, target, false, base);
            case "ERR_INVALID_PACKAGE_CONFIG":
                return new codes.ERR_INVALID_PACKAGE_CONFIG(`${file}.`, base, undefined);
        }
        return undefined;
    }

    Module._resolveFilename = (request, parent, isMain, options) => {
        const builtin = builtinId(request);
        if (builtin !== undefined) return request;
        if (depth <= 1) native.clearCache();
        let directories = [parent?.filename ? path.dirname(parent.filename) : process.cwd()];
        if (options?.paths !== undefined) {
            if (!ArrayIsArray(options.paths)) throw new codes.ERR_INVALID_ARG_VALUE("options.paths", options.paths);
            directories = options.paths;
        }
        let failure;
        for (const directory of directories) {
            const result = native.resolve(true, request, path.resolve(directory));
            if (typeof result === "string") return result;
            failure ??= result;
        }
        const base = failure?.code === "ERR_PACKAGE_IMPORT_NOT_DEFINED" ? parent?.filename : undefined;
        throw packageError(failure ?? {}, request, base) ?? notFound(request, parent);
    };

    Module._load = (request, parent, isMain) => {
        const builtin = builtinId(request);
        if (builtin !== undefined && StringPrototypeStartsWith(request, "node:")) return loadBuiltin(builtin);
        const filename = Module._resolveFilename(request, parent);
        const cached = Module._cache[filename];
        if (cached !== undefined) {
            addChild(parent, cached);
            if (loadingModules.has(cached)) {
                throw new codes.ERR_REQUIRE_CYCLE_MODULE(`Cannot require() ES Module ${filename} in a cycle.`);
            }
            return cached.exports;
        }
        if (builtin !== undefined) return loadBuiltin(builtin);
        const module = new Module(filename, parent);
        Module._cache[filename] = module;
        let loaded = false;
        try {
            module.load(filename);
            loaded = true;
        } finally {
            if (!loaded) {
                delete Module._cache[filename];
                const index = ArrayIsArray(parent?.children) ? ArrayPrototypeIndexOf(parent.children, module) : -1;
                if (index !== -1) ArrayPrototypeSplice(parent.children, index, 1);
            }
        }
        return module.exports;
    };

    /** Call the function that a CommonJS file compiles to. */
    function runModule(module, run, filename) {
        const { exports } = module;
        return ReflectApply(run, exports, [exports, makeRequire(module), module, filename, path.dirname(filename)]);
    }

    ObjectAssign(Module.prototype, {
        load(filename) {
            this.filename ??= filename;
            this.paths ??= Module._nodeModulePaths(path.dirname(filename));
            // A registered extension may have several dots.
            const name = path.basename(filename);
            let extension = ".js";
            for (let index = name.indexOf(".", 1); index !== -1; index = name.indexOf(".", index + 1)) {
                const candidate = StringPrototypeSlice(name, index);
                if (Module._extensions[candidate]) {
                    extension = candidate;
                    break;
                }
            }
            Module._extensions[extension](this, filename);
            this.loaded = true;
        },
        require(id) {
            validateString(id, "id");
            if (id === "") throw new codes.ERR_INVALID_ARG_VALUE("id", id, "must be a non-empty string");
            depth++;
            try {
                return Module._load(id, this);
            } finally {
                depth--;
            }
        },
        _compile(content, filename) {
            return runModule(this, native.compile(content, filename), filename);
        },
    });
    ObjectDefineProperty(Module.prototype, "constructor", { __proto__: null, get: () => Module });
    ObjectDefineProperty(Module.prototype, "parent", {
        __proto__: null,
        configurable: true,
        get() { return parents.get(this); },
        set(value) { parents.set(this, value); },
    });

    function requireModule(module, filename) {
        loadingModules.add(module);
        try {
            own(module, "exports", native.requireModule(filename));
        } finally {
            loadingModules.delete(module);
        }
    }

    Module._extensions[".js"] = (module, filename) => {
        const format = native.format(filename);
        if (format === "module") {
            requireModule(module, filename);
            return;
        }
        const source = native.readSource(filename);
        let run;
        try {
            run = native.compile(source, filename);
        } catch (error) {
            // Without a package type, a file that only parses as an ES module is one.
            if (format === "commonjs" || !native.isModuleSyntax(source)) throw error;
            requireModule(module, filename);
            return;
        }
        runModule(module, run, filename);
    };
    Module._extensions[".json"] = (module, filename) => {
        const content = native.readSource(filename);
        try {
            own(module, "exports", JSONParse(content));
        } catch (error) {
            error.message = `${filename}: ${error.message}`;
            throw error;
        }
    };
    Module._extensions[".node"] = (module, filename) => {
        const error = new Error(`Native addons are not available in mongo-sh: ${filename}`);
        error.code = "ERR_DLOPEN_FAILED";
        throw error;
    };

    function makeRequire(module) {
        function require(path) {
            return module.require(path);
        }
        function resolve(request, options) {
            validateString(request, "request");
            if (StringPrototypeStartsWith(request, "node:") && !Module.isBuiltin(request)) throw notFound(request, module);
            return Module._resolveFilename(request, module, false, options);
        }
        function paths(request) {
            validateString(request, "request");
            return Module._resolveLookupPaths(request, module);
        }
        require.resolve = resolve;
        resolve.paths = paths;
        own(require, "main", undefined);
        require.extensions = Module._extensions;
        require.cache = Module._cache;
        return require;
    }

    function requireFrom(filename) {
        const directory = StringPrototypeEndsWith(filename, "/") || (isWindows && StringPrototypeEndsWith(filename, "\\"));
        const module = new Module(directory ? path.join(filename, "noop.js") : filename);
        module.filename = module.id;
        module.paths = Module._nodeModulePaths(module.path);
        return makeRequire(module);
    }

    Module.createRequire = function createRequire(filename) {
        const { isURL, URL, fileURLToPath } = internalRequire("internal/url");
        const expected = "must be a file URL object, file URL string, or absolute path string";
        if (typeof filename === "string" && path.isAbsolute(filename)) return requireFrom(filename);
        if (typeof filename !== "string" && !isURL(filename)) throw new codes.ERR_INVALID_ARG_VALUE("filename", filename, expected);
        let file;
        try {
            file = fileURLToPath(new URL(filename));
        } catch {
            throw new codes.ERR_INVALID_ARG_VALUE("filename", filename, expected);
        }
        return requireFrom(file);
    };
    Module.findSourceMap = sourceURL => undefined;
    Module.syncBuiltinESMExports = () => {};
    Module.Module = Module;

    /** The `require` of the shell itself, which keeps the directory that the shell started in. */
    function shellRequire(directory, interactive) {
        if (!interactive) return requireFrom(path.join(directory, "index.js"));
        const module = new Module("<repl>");
        module.paths = Module._nodeModulePaths(directory);
        module.path = directory;
        return makeRequire(module);
    }

    return { Module, shellRequire, loadBuiltin, packageError };
})
