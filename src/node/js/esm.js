// ES modules: what `import` finds, and what the engine compiles for it.
(function (native, node, loader) {
    "use strict";
    const { Module, loadBuiltin, packageError } = loader;
    const { require, internalBinding, primordials } = node;
    const {
        ArrayPrototypeIndexOf, ArrayPrototypePush, JSONParse, JSONStringify, ObjectKeys,
        ObjectPrototypeHasOwnProperty, PromisePrototypeThen, StringPrototypeEndsWith, StringPrototypeIndexOf, StringPrototypeIsWellFormed,
        StringPrototypeReplaceAll, StringPrototypeSlice, StringPrototypeSplit, StringPrototypeStartsWith,
        decodeURIComponent,
    } = primordials;
    const path = require("path");
    const { codes } = require("internal/errors");
    const { URL, fileURLToPath, pathToFileURL } = require("internal/url");
    const { internalModuleStat, realpath } = internalBinding("fs");

    const shellURL = pathToFileURL(path.join(native.directory, "repl")).href;
    // The names of the modules that `require()` evaluates start with this.
    const internalPrefix = "mongo-sh:";

    // The files whose evaluation may be on the stack. `require()` of an ES
    // module must not reach these again: the engine cannot evaluate a module
    // that it is already evaluating.
    let active = [], turn = -1, barrier = 0;
    function startTurn() {
        if (native.turn() === turn) return;
        turn = native.turn();
        active = [];
        barrier = 0;
    }
    function refuseCycle(url) {
        startTurn();
        const index = ArrayPrototypeIndexOf(active, url);
        if (index === -1 || index >= barrier) return;
        const file = fileURLToPath(url);
        throw new codes.ERR_REQUIRE_CYCLE_MODULE(`Cannot require() ES Module ${file} in a cycle.`);
    }

    function parentOf(base) {
        if (StringPrototypeStartsWith(base, "file:") || StringPrototypeStartsWith(base, "data:")) return base;
        return path.isAbsolute(base) ? pathToFileURL(base).href : shellURL;
    }
    const describe = url => StringPrototypeStartsWith(url, "file:") ? fileURLToPath(url) : url;

    /** The package that a request names, such as `a` or `@a/b`. */
    function packageNameOf(request) {
        const parts = StringPrototypeSplit(request, "/");
        return StringPrototypeStartsWith(request, "@") ? `${parts[0]}/${parts[1]}` : parts[0];
    }

    /** What the request would name with the rules of `require()`, as a hint. */
    function addHint(error, request, parent) {
        const directory = path.dirname(fileURLToPath(parent));
        const found = native.resolve(true, request, directory);
        if (typeof found !== "string") return error;
        const inPackage = StringPrototypeIndexOf(found, path.join("/node_modules", packageNameOf(request), "/"));
        let hint;
        if (!StringPrototypeStartsWith(request, ".") && inPackage !== -1) {
            hint = StringPrototypeSlice(found, inPackage + "/node_modules/".length);
        } else {
            hint = path.relative(directory, found);
            if (!StringPrototypeStartsWith(hint, ".")) hint = `./${hint}`;
        }
        if (path.sep === "\\") hint = StringPrototypeReplaceAll(hint, "\\", "/");
        error.message += `\nDid you mean to import ${JSONStringify(hint)}?`;
        return error;
    }

    function finish(url, request, parent) {
        const file = fileURLToPath(url);
        const kind = internalModuleStat(file);
        if (kind === 1) {
            throw addHint(new codes.ERR_UNSUPPORTED_DIR_IMPORT(file, describe(parent), url.href), request, parent);
        }
        if (kind !== 0) throw addHint(new codes.ERR_MODULE_NOT_FOUND(file, describe(parent), url.href), request, parent);
        const real = pathToFileURL(realpath(file, "utf8"));
        real.search = url.search;
        real.hash = url.hash;
        return real.href;
    }

    function resolvePackage(request, parent) {
        const directory = path.dirname(fileURLToPath(parent));
        const result = native.resolve(false, request, directory);
        if (typeof result === "string") return pathToFileURL(result).href;
        const location = describe(parent);
        const error = packageError(result, request, location);
        if (error !== undefined) throw error;
        // Find how far the lookup got, for the message.
        const name = packageNameOf(request);
        const subpath = StringPrototypeSlice(request, name.length + 1);
        for (const folder of Module._nodeModulePaths(directory)) {
            const root = path.join(folder, name);
            if (internalModuleStat(root) !== 1) continue;
            if (subpath !== "") {
                const file = path.join(root, subpath);
                throw addHint(new codes.ERR_MODULE_NOT_FOUND(file, location, pathToFileURL(file).href), request, parent);
            }
            // The main file of a package may leave out its extension.
            const main = native.resolve(true, root, directory);
            if (typeof main === "string") return pathToFileURL(main).href;
            throw new codes.ERR_MODULE_NOT_FOUND(path.join(root, "index.js"), location, undefined);
        }
        throw new codes.ERR_MODULE_NOT_FOUND(name, location, undefined);
    }

    function resolve(request, base) {
        if (StringPrototypeStartsWith(base, internalPrefix)) {
            refuseCycle(request);
            return request;
        }
        if (Module.isBuiltin(request)) return StringPrototypeStartsWith(request, "node:") ? request : `node:${request}`;
        if (StringPrototypeStartsWith(request, "node:")) throw new codes.ERR_UNKNOWN_BUILTIN_MODULE(request);
        const parent = parentOf(base);
        let resolved;
        const { 0: first } = request;
        if (first === "/" || primordials.RegExpPrototypeTest(/^\.\.?(\/|$)/, request)) {
            resolved = finish(new URL(request, parent), request, parent);
        } else if (first !== "#" && URL.canParse(request)) {
            const url = new URL(request);
            if (url.protocol === "data:") return url.href;
            if (url.protocol !== "file:") throw new codes.ERR_UNSUPPORTED_ESM_URL_SCHEME(url, ["file", "data"]);
            resolved = finish(url, request, parent);
        } else {
            resolved = resolvePackage(request, parent);
        }
        if (StringPrototypeStartsWith(resolved, "file:")) refuseCycle(resolved);
        return resolved;
    }

    /** A module that exports a value and some of its properties. */
    function synthetic(value, names, withExports) {
        let source = "const { value } = import.meta; export default value;";
        if (withExports) source += ' export { value as "module.exports" };';
        let index = 0;
        for (const name of names) {
            if (name === "default" || (withExports && name === "module.exports") || !StringPrototypeIsWellFormed(name)) continue;
            const text = JSONStringify(name);
            source += ` const v${index} = value[${text}]; export { v${index} as ${text} };`;
            index++;
        }
        return { source, meta: { value } };
    }
    const namesOf = value => value !== null && (typeof value === "object" || typeof value === "function") ? ObjectKeys(value) : [];

    function checkType(url, format, type) {
        if (type !== undefined && type !== null && type !== "json") throw new codes.ERR_IMPORT_ATTRIBUTE_UNSUPPORTED("type", type, url);
        if (format === "json" && type !== "json") throw new codes.ERR_IMPORT_ATTRIBUTE_MISSING(url, "type", "json");
        if (format !== "json" && type === "json") throw new codes.ERR_IMPORT_ATTRIBUTE_TYPE_INCOMPATIBLE(url, "json");
    }

    function ecmaScript(url, source, file) {
        startTurn();
        ArrayPrototypePush(active, url);
        const location = file === undefined ? {} : { dirname: path.dirname(file), filename: file };
        return { source, meta: { ...location, main: false, resolve: request => resolve(`${request}`, url), url } };
    }

    function loadData(url, type) {
        const comma = StringPrototypeIndexOf(url, ",");
        const header = StringPrototypeSlice(url, 5, comma);
        const mime = StringPrototypeSplit(header, ";")[0];
        const format = mime === "application/json" ? "json" : mime === "text/javascript" ? "module" : undefined;
        if (format === undefined) throw new codes.ERR_UNKNOWN_MODULE_FORMAT(mime, url);
        const body = decodeURIComponent(StringPrototypeSlice(url, comma + 1));
        const source = StringPrototypeEndsWith(header, ";base64") ? require("buffer").Buffer.from(body, "base64").toString() : body;
        checkType(url, format, type);
        return format === "json" ? synthetic(JSONParse(source), [], false) : ecmaScript(url, source);
    }

    function loadFile(url, type) {
        const file = fileURLToPath(url);
        const extension = path.extname(file);
        let format = native.format(file);
        let source;
        if (format === null || format === undefined) {
            if (extension !== "" && extension !== ".js") throw new codes.ERR_UNKNOWN_FILE_EXTENSION(extension, file);
            // Without a package type, the syntax of the file decides.
            source = native.readSource(file);
            format = native.isModuleSyntax(source) ? "module" : "commonjs";
        }
        checkType(url, format, type);
        switch (format) {
            case "json": return synthetic(JSONParse(native.readSource(file)), [], false);
            case "module": return ecmaScript(url, source ?? native.readSource(file), file);
            case "commonjs": {
                // Node finds the names of the exports without running the file. Here
                // the file runs now, a little before the modules that import it.
                const exports = Module._load(file);
                return synthetic(exports, namesOf(exports), true);
            }
            default: throw new codes.ERR_UNKNOWN_FILE_EXTENSION(extension, file);
        }
    }

    function load(url, type) {
        if (StringPrototypeStartsWith(url, "data:")) return loadData(url, type);
        if (!StringPrototypeStartsWith(url, "node:")) return loadFile(url, type);
        const exports = loadBuiltin(StringPrototypeSlice(url, 5));
        return synthetic(exports, ObjectKeys(exports), false);
    }

    let wrappers = 0;
    function evaluate(source) {
        const previous = barrier;
        const start = active.length;
        barrier = start;
        try {
            const { 0: state, 1: promise, 2: namespace } = native.evaluate(`${internalPrefix}${wrappers++}`, source);
            if (state === "fulfilled") return namespace;
            PromisePrototypeThen(promise, undefined, () => {});
            if (state === "pending") throw new codes.ERR_REQUIRE_ASYNC_MODULE(undefined, undefined, undefined);
            throw namespace;
        } finally {
            // Everything that this call loaded has also finished.
            if (active.length > start) active.length = start;
            barrier = previous;
        }
    }

    function requireModule(file) {
        const url = pathToFileURL(file).href;
        const name = JSONStringify(url);
        startTurn();
        const namespace = evaluate(`import * as namespace from ${name}; export { namespace };`);
        if (ObjectPrototypeHasOwnProperty(namespace, "module.exports")) return namespace["module.exports"];
        if (!ObjectPrototypeHasOwnProperty(namespace, "default") || ObjectPrototypeHasOwnProperty(namespace, "__esModule")) return namespace;
        // Compiled packages look for this mark before they use `default`.
        const marked = `${internalPrefix}${wrappers}:marked`;
        native.declare(marked, `export * from ${name}; export { default } from ${name}; export const __esModule = true;`);
        return evaluate(`import * as namespace from ${JSONStringify(marked)}; export { namespace };`);
    }

    return { resolve, load, requireModule };
})
