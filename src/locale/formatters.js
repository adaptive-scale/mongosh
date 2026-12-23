(function (Intl, native, helpers) {
    'use strict';

    const { selected, optionsObject, define, expose } = helpers;
    const numberValueOf = Number.prototype.valueOf;
    const bigintValueOf = BigInt.prototype.valueOf;
    const dateGetTime = Date.prototype.getTime;
    const apply = Reflect.apply;

    class NumberFormat {
        #formatter;
        #format;
        constructor(...[locales, options]) {
            this.#formatter = native.numberFormat(selected(locales), optionsObject(options));
        }
        get format() {
            return this.#format ??= ({ format: value => this.#formatter.format(value, false) }).format;
        }
        formatToParts(value) { return this.#formatter.format(value, true); }
        resolvedOptions() { return { ...this.#formatter.resolved }; }
    }

    class DateTimeFormat {
        #formatter;
        #format;
        constructor(...[locales, options]) {
            this.#formatter = native.dateFormatter(selected(locales), optionsObject(options), 'date');
        }
        get format() {
            return this.#format ??= ({ format: date => this.#formatter.format(date, false) }).format;
        }
        formatToParts(date) { return this.#formatter.format(date, true); }
        formatRange(start, end) { return this.#formatter.range(start, end); }
        resolvedOptions() { return { ...this.#formatter.resolved }; }
    }

    class RelativeTimeFormat {
        #formatter;
        constructor(...[locales, options]) {
            this.#formatter = native.relativeTime(selected(locales), optionsObject(options));
        }
        format(value, unit) { return this.#formatter.format(value, `${unit}`, false); }
        formatToParts(value, unit) { return this.#formatter.format(value, `${unit}`, true); }
        resolvedOptions() { return { ...this.#formatter.resolved }; }
    }

    class DisplayNames {
        #formatter;
        constructor(...[locales, options]) {
            this.#formatter = native.displayNames(selected(locales), optionsObject(options));
        }
        of(code) { return this.#formatter.of(`${code}`); }
        resolvedOptions() { return { ...this.#formatter.resolved }; }
    }

    class DurationFormat {
        #formatter;
        constructor(...[locales, options]) {
            this.#formatter = native.duration(selected(locales), optionsObject(options));
        }
        format(duration) { return this.#formatter.format(duration, false); }
        formatToParts(duration) { return this.#formatter.format(duration, true); }
        resolvedOptions() { return { ...this.#formatter.resolved }; }
    }

    expose({ NumberFormat, DateTimeFormat, RelativeTimeFormat, DisplayNames, DurationFormat }, ['NumberFormat', 'DateTimeFormat']);
    Object.defineProperty(Intl, Symbol.toStringTag, { value: 'Intl', configurable: true });
    define(Intl, { supportedValuesOf(key) { return native.supportedValues(`${key}`); } });
    for (const [prototype, valueOf] of [[Number.prototype, numberValueOf], [BigInt.prototype, bigintValueOf]]) {
        define(prototype, {
            toLocaleString(...args) {
                const value = apply(valueOf, this, []);
                return new NumberFormat(...args).format(value);
            }
        });
    }
    for (const [name, defaults] of [['toLocaleString', 'all'], ['toLocaleDateString', 'date'], ['toLocaleTimeString', 'time']]) {
        define(Date.prototype, {
            [name](...args) {
                const timestamp = apply(dateGetTime, this, []);
                if (Number.isNaN(timestamp)) return 'Invalid Date';
                return native.dateFormatter(selected(args[0]), optionsObject(args[1]), defaults).format(timestamp, false);
            }
        });
    }
})
