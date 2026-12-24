Object.getOwnPropertyNames(Intl).sort()
###
new Intl.PluralRules('en', { type: 'ordinal' }).select(2)
###
['ä', 'z', 'a'].sort(new Intl.Collator('sv').compare)
###
['ä', 'z', 'a'].sort((a, b) => a.localeCompare(b, 'de'))
###
['b', 'a', 'B', 'A'].sort((a, b) => a.localeCompare(b))
###
['a10', 'a2'].sort((a, b) => a.localeCompare(b, undefined, { numeric: true }))
###
'a'.localeCompare('A', 'en', { sensitivity: 'base' })
###
new Intl.ListFormat('en', { type: 'conjunction' }).format(['a', 'b', 'c'])
###
new Intl.RelativeTimeFormat('en', { numeric: 'auto' }).format(-1, 'day')
###
new Intl.DisplayNames('en', { type: 'region' }).of('NL')
###
[...new Intl.Segmenter('en', { granularity: 'word' }).segment('hi you')].length
###
new Intl.Locale('en-US').maximize().toString()
###
Intl.getCanonicalLocales('EN-us')
###
typeof Intl.DateTimeFormat().resolvedOptions().timeZone
###
new Date(Date.UTC(2024, 0, 31, 15)).toLocaleString('en-US', { timeZone: 'UTC' })
###
new Date(Date.UTC(2024, 0, 31, 15)).toLocaleString('de-DE', { timeZone: 'UTC' })
###
new Date(Date.UTC(2024, 0, 31, 15)).toLocaleString('en-US', { timeZone: 'America/New_York', timeZoneName: 'short' })
###
new Date(Date.UTC(2024, 0, 31, 15)).toLocaleTimeString('en-US', { timeZone: 'UTC' })
###
new Date(Date.UTC(2024, 0, 31, 15)).toLocaleDateString('en-US', { weekday: 'long', year: 'numeric', month: 'long', day: 'numeric', timeZone: 'UTC' })
###
new Date(Date.UTC(2024, 0, 31, 15)).toLocaleDateString('en-CA', { timeZone: 'UTC' })
###
new Date(Date.UTC(2024, 0, 31, 15)).toLocaleDateString('ja-JP', { dateStyle: 'full', timeZone: 'UTC' })
###
new Date(Date.UTC(2024, 0, 31, 15)).toLocaleDateString('nl-NL', { month: 'short', day: '2-digit', timeZone: 'UTC' })
###
new Date(0).toLocaleString('en-US', { timeZone: 'Mars/Base' })
###
new Intl.DateTimeFormat('en-US', { timeZone: 'UTC' }).formatToParts(new Date(0))
###
new Intl.DateTimeFormat('en-US', { timeZone: 'UTC', month: 'short', day: 'numeric' }).formatRange(new Date(0), new Date(864e5 * 3))
###
new Intl.DateTimeFormat('en', { hour: 'numeric', hour12: false, timeZone: 'UTC' }).format(new Date(0))
###
(1234.5).toLocaleString('en-US', { style: 'currency', currency: 'USD', currencyDisplay: 'name' })
###
(1234.5).toLocaleString('en-US', { style: 'unit', unit: 'kilometer-per-hour' })
###
(1234567).toLocaleString('en-US', { notation: 'compact' })
###
(1234567).toLocaleString('en-US', { notation: 'scientific' })
###
(123456).toLocaleString('en-US', { maximumSignificantDigits: 2 })
###
(5).toLocaleString('en-US', { signDisplay: 'always' })
###
123456789012345678901234567890n.toLocaleString('en-US')
###
new Intl.NumberFormat('en-US').formatToParts(1234.5)
###
new Intl.NumberFormat('en-US', { style: 'currency', currency: 'EUR' }).resolvedOptions()
###
[new Intl.NumberFormat('en-US'), new Intl.DateTimeFormat('en-US'), Intl]
###
['I'.toLocaleLowerCase('tr'), 'i'.toLocaleUpperCase('tr')]
###
/\(Coordinated Universal Time\)|\(.+\)$/.test(new Date(0).toString())
###
const t=f=>{try{f();print("ok")}catch(e){print(e.name,e.message)}};
for (const [c,o] of [["Collator",{usage:"x"}],["PluralRules",{type:"x"}],["ListFormat",{type:"x"}],["ListFormat",{style:"x"}],["RelativeTimeFormat",{numeric:"x"}],["DateTimeFormat",{month:"x"}],["DateTimeFormat",{dateStyle:"x"}],["Segmenter",{granularity:"x"}],["DisplayNames",{type:"x"}],["PluralRules",{minimumFractionDigits:101}]]) t(()=>new Intl[c]("en",o));
for (const [l,o,v] of [["en-US",{currencySign:"accounting"},-5],["de",{},5],["en",{currencyDisplay:"name"},5],["en",{currencyDisplay:"code"},5],["fr",{},-1234.5],["ja",{currency:"JPY"},5]])
print(JSON.stringify(new Intl.NumberFormat(l,{style:"currency",currency:"EUR",...o}).formatToParts(v)));
###
const codes = text => Array.from(text, ch => ch.codePointAt(0) < 127 ? ch : 'U+' + ch.codePointAt(0).toString(16)).join(' ');
const show = (locale, options) => [-5, 5].forEach(value => print(locale, new Intl.NumberFormat(locale, options).formatToParts(value).map(part => part.type + ': ' + codes(part.value)).join(' | ')));
for (const locale of ['he-IL', 'ar-EG', 'ar', 'nl', 'de-CH', 'en']) show(locale, { style: 'currency', currency: 'USD' });
show('de', { style: 'currency', currency: 'USD', currencyDisplay: 'name' }); show('he');
