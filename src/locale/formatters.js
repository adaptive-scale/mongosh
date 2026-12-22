(function (Intl, native, defaultLocale) {
    'use strict';

    const canonicalLocales = Intl.getCanonicalLocales;
    const select = locales => canonicalLocales(locales)[0] ?? defaultLocale;
    const numberValueOf = Number.prototype.valueOf;
    const bigintValueOf = BigInt.prototype.valueOf;
    const dateGetTime = Date.prototype.getTime;
    const apply = Reflect.apply;

    function optionsObject(options) {
        if (options === null) throw new TypeError('Cannot convert undefined or null to object');
        return options;
    }

    class NumberFormat {
        #formatter;
        #format;
        constructor(...[locales, options]) {
            this.#formatter = native.numberFormat(select(locales), optionsObject(options));
        }
        get format() {
            return this.#format ??= ({ format: value => this.#formatter.format(value, false) }).format;
        }
        formatToParts(value) { return this.#formatter.format(value, true); }
        resolvedOptions() { return { ...this.#formatter.resolved }; }
        static supportedLocalesOf(locales) { return canonicalLocales(locales); }
    }

    class DateTimeFormat {
        #formatter;
        #format;
        constructor(...[locales, options]) {
            this.#formatter = native.dateFormatter(select(locales), optionsObject(options), 'date');
        }
        get format() {
            return this.#format ??= ({ format: date => this.#formatter.format(date, false) }).format;
        }
        formatToParts(date) { return this.#formatter.format(date, true); }
        formatRange(start, end) { return this.#formatter.range(start, end); }
        resolvedOptions() { return { ...this.#formatter.resolved }; }
        static supportedLocalesOf(locales) { return canonicalLocales(locales); }
    }

    class RelativeTimeFormat {
        #formatter;
        constructor(...[locales, options]) {
            this.#formatter = native.relativeTime(select(locales), optionsObject(options));
        }
        format(value, unit) { return this.#formatter.format(value, `${unit}`, false); }
        formatToParts(value, unit) { return this.#formatter.format(value, `${unit}`, true); }
        resolvedOptions() { return { ...this.#formatter.resolved }; }
        static supportedLocalesOf(locales) { return canonicalLocales(locales); }
    }

    class DisplayNames {
        #formatter;
        constructor(...[locales, options]) {
            this.#formatter = native.displayNames(select(locales), optionsObject(options));
        }
        of(code) { return this.#formatter.of(`${code}`); }
        resolvedOptions() { return { ...this.#formatter.resolved }; }
        static supportedLocalesOf(locales) { return canonicalLocales(locales); }
    }

    class DurationFormat {
        #formatter;
        constructor(...[locales, options]) {
            this.#formatter = native.duration(select(locales), optionsObject(options));
        }
        format(duration) { return this.#formatter.format(duration, false); }
        formatToParts(duration) { return this.#formatter.format(duration, true); }
        resolvedOptions() { return { ...this.#formatter.resolved }; }
        static supportedLocalesOf(locales) { return canonicalLocales(locales); }
    }

    for (const [name, constructor] of Object.entries({ NumberFormat, DateTimeFormat, RelativeTimeFormat, DisplayNames, DurationFormat })) {
        const value = name === 'NumberFormat' || name === 'DateTimeFormat' ? new Proxy(constructor, {
            apply(target, _receiver, args) { return Reflect.construct(target, args); }
        }) : constructor;
        Object.defineProperty(Intl, name, { value, writable: true, configurable: true });
        Object.defineProperty(constructor.prototype, Symbol.toStringTag, { value: `Intl.${name}`, configurable: true });
    }
    Object.defineProperty(Intl, Symbol.toStringTag, { value: 'Intl', configurable: true });
    Object.defineProperty(Intl, 'supportedValuesOf', {
        value: { supportedValuesOf(key) { return native.supportedValues(`${key}`); } }.supportedValuesOf,
        configurable: true, writable: true
    });
    for (const [prototype, valueOf] of [[Number.prototype, numberValueOf], [BigInt.prototype, bigintValueOf]]) {
        Object.defineProperty(prototype, 'toLocaleString', {
            value: { toLocaleString(...args) {
                const value = apply(valueOf, this, []);
                return new NumberFormat(...args).format(value);
            } }.toLocaleString,
            configurable: true, writable: true
        });
    }
    for (const [name, defaults] of [['toLocaleString', 'all'], ['toLocaleDateString', 'date'], ['toLocaleTimeString', 'time']]) {
        Object.defineProperty(Date.prototype, name, {
            value: { [name](...args) {
                const timestamp = apply(dateGetTime, this, []);
                if (Number.isNaN(timestamp)) return 'Invalid Date';
                return native.dateFormatter(select(args[0]), optionsObject(args[1]), defaults).format(timestamp, false);
            } }[name],
            configurable: true, writable: true
        });
    }
})
