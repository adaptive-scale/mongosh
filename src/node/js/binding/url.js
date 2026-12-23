// `internalBinding('url')`.
(function (realm, native) {
    "use strict";
    const { require: requireBuiltin } = realm;
    const { parse, update, pathToFileURL } = native;

    const urlComponents = new Uint32Array(9);
    const invalid = (input, base) => {
        const { ERR_INVALID_URL } = requireBuiltin("internal/errors").codes;
        return new ERR_INVALID_URL(input, base);
    };
    return {
        urlComponents,
        parse(input, base, raise) {
            const href = parse(urlComponents, input, base);
            if (href === undefined && raise) throw invalid(input, base);
            return href;
        },
        update: (href, action, value) => update(urlComponents, href, action, value) ?? false,
        pathToFileURL(path, windows, host) {
            const href = pathToFileURL(urlComponents, path, windows, host);
            if (href === undefined) throw invalid(path);
            return href;
        },
    };
})
