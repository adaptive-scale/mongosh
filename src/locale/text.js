(function (Intl, native) {
    'use strict';

    function canonicalLocales(locales) {
        if (locales === undefined) return [];
        const input = typeof locales === 'string' || locales instanceof Locale ? [locales] : locales;
        if (input === null) throw new TypeError('Cannot convert undefined or null to object');
        const result = new Set();
        const length = Math.min(Math.max(0, Math.trunc(Number(input.length)) || 0), Number.MAX_SAFE_INTEGER);
        for (let i = 0; i < length; i++) {
            if (!(i in Object(input))) continue;
            const item = input[i];
            if (typeof item !== 'string' && (item === null || typeof item !== 'object' && typeof item !== 'function')) {
                throw new TypeError('Language ID should be string or object.');
            }
            result.add(native.locale(String(item), undefined).tag);
        }
        return [...result];
    }

    function selected(locales) {
        return canonicalLocales(locales)[0] ?? native.defaultLocale;
    }

    function optionsObject(options) {
        if (options === null) throw new TypeError('Cannot convert undefined or null to object');
        return options;
    }

    // Replace methods of an object, or add them, as the engine defines its own.
    function define(object, methods) {
        for (const [name, value] of Object.entries(methods)) {
            Object.defineProperty(object, name, { value, writable: true, configurable: true });
        }
    }

    // Add classes to Intl. Those in `callable` also work without `new`.
    function expose(classes, callable) {
        for (const [name, constructor] of Object.entries(classes)) {
            const value = callable.includes(name) ? new Proxy(constructor, {
                apply(target, _receiver, args) { return Reflect.construct(target, args); }
            }) : constructor;
            define(Intl, { [name]: value });
            Object.defineProperty(constructor.prototype, Symbol.toStringTag, { value: `Intl.${name}`, configurable: true });
            if (constructor !== Locale) {
                define(constructor, { supportedLocalesOf(locales) { return canonicalLocales(locales); } });
            }
        }
    }

    class Locale {
        #data;
        constructor(tag) {
            if (typeof tag !== 'string' && (tag === null || typeof tag !== 'object')) {
                throw new TypeError('First argument to Intl.Locale constructor must be a string or an object');
            }
            this.#data = native.locale(String(tag), undefined);
        }
        get baseName() { return this.#data.baseName; }
        get language() { return this.#data.language; }
        get script() { return this.#data.script; }
        get region() { return this.#data.region; }
        maximize() { return new Locale(native.locale(this.#data.tag, 'maximize').tag); }
        minimize() { return new Locale(native.locale(this.#data.tag, 'minimize').tag); }
        toString() { return this.#data.tag; }
    }

    class Collator {
        #formatter;
        constructor(...[locales, options]) {
            this.#formatter = native.collator(selected(locales), optionsObject(options));
        }
        get compare() { return this.#formatter.compare; }
        resolvedOptions() { return { ...this.#formatter.resolved }; }
    }

    class ListFormat {
        #formatter;
        constructor(...[locales, options]) {
            this.#formatter = native.listFormatter(selected(locales), optionsObject(options));
        }
        format(items) {
            if (items === undefined) return '';
            const list = [];
            for (const item of items) {
                if (typeof item !== 'string') throw new TypeError('Iterable yielded a value that is not a string');
                list.push(item);
            }
            return this.#formatter.format(list);
        }
        resolvedOptions() { return { ...this.#formatter.resolved }; }
    }

    class PluralRules {
        #formatter;
        constructor(...[locales, options]) {
            this.#formatter = native.pluralRules(selected(locales), optionsObject(options));
        }
        select(value) { return this.#formatter.select(value); }
        resolvedOptions() {
            const resolved = this.#formatter.resolved;
            return { ...resolved, pluralCategories: [...resolved.pluralCategories] };
        }
    }

    class Segments {
        #text;
        #granularity;
        #bounds;
        constructor(text, granularity) {
            this.#text = text;
            this.#granularity = granularity;
        }
        #boundaries() {
            return this.#bounds ??= native.boundaries(this.#text, this.#granularity);
        }
        #record(i) {
            const entries = this.#boundaries();
            const index = i === 0 ? 0 : entries[i - 1].end;
            const { end, word } = entries[i];
            const record = { segment: this.#text.slice(index, end), index, input: this.#text };
            if (this.#granularity === 'word') record.isWordLike = word;
            return record;
        }
        containing(index) {
            index = Math.trunc(Number(index)) || 0;
            if (index < 0 || index >= this.#text.length) return undefined;
            const entries = this.#boundaries();
            let start = 0;
            let end = entries.length;
            while (start < end) {
                const mid = start + Math.floor((end - start) / 2);
                if (entries[mid].end <= index) start = mid + 1;
                else end = mid;
            }
            return this.#record(start);
        }
        *[Symbol.iterator]() {
            const length = this.#boundaries().length;
            for (let i = 0; i < length; i++) yield this.#record(i);
        }
    }

    class Segmenter {
        #options;
        constructor(...[locales, options]) {
            const locale = selected(locales);
            const requested = optionsObject(options)?.granularity;
            const granularity = requested === undefined ? 'grapheme' : String(requested);
            if (!['grapheme', 'word', 'sentence'].includes(granularity)) {
                throw new RangeError(`Value ${granularity} out of range for Intl.Segmenter options property granularity`);
            }
            this.#options = { locale, granularity };
        }
        segment(text) { return new Segments(`${text}`, this.#options.granularity); }
        resolvedOptions() { return { ...this.#options }; }
    }

    expose({ Locale, Collator, ListFormat, PluralRules, Segmenter }, ['Collator']);
    define(Intl, { getCanonicalLocales(locales) { return canonicalLocales(locales); } });
    define(String.prototype, {
        localeCompare(other, ...[locales, options]) {
            if (this == null) throw new TypeError('String.prototype.localeCompare called on null or undefined');
            return native.collator(selected(locales), optionsObject(options)).compare(this, other);
        }
    });
    for (const [name, upper] of [['toLocaleLowerCase', false], ['toLocaleUpperCase', true]]) {
        define(String.prototype, {
            [name](...args) {
                if (this == null) throw new TypeError(`String.prototype.${name} called on null or undefined`);
                const text = `${this}`;
                const locale = selected(args[0]);
                let result = '';
                let start = 0;
                for (let i = 0; i < text.length; i++) {
                    const unit = text.charCodeAt(i);
                    if (unit < 0xd800 || unit > 0xdfff) continue;
                    const next = text.charCodeAt(i + 1);
                    if (unit < 0xdc00 && next >= 0xdc00 && next <= 0xdfff) {
                        i++;
                        continue;
                    }
                    result += native.caseMap(text.slice(start, i), locale, upper) + text[i];
                    start = i + 1;
                }
                return result + native.caseMap(text.slice(start), locale, upper);
            }
        });
    }
    return { selected, optionsObject, define, expose };
})
