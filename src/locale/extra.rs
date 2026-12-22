//! ICU formatters for display names, relative time, and durations.

use fixed_decimal::Decimal;
use icu_experimental::{
    displaynames::{
        multi::{LocaleDisplayNamesFormatter, RegionDisplayNames, ScriptDisplayNames},
        DisplayNamesOptions, Fallback, LanguageDisplay, Style,
    },
    duration::{
        options::{BaseStyle, DurationFormatterOptions},
        Duration, DurationFormatter, DurationSign, ValidatedDurationFormatterOptions,
    },
    relativetime::{options::Numeric, RelativeTimeFormatter, RelativeTimeFormatterOptions},
};
use rquickjs::{Array, Coerced, Ctx, Exception, Function, Object, Result, Value};

use super::{
    number, option,
    parts::Formatted,
    text::{canonicalize, enum_option},
};
use crate::js::object;

fn relative_time<'js>(ctx: Ctx<'js>, selected: String, options: Value<'js>) -> Result<Object<'js>> {
    let locale = canonicalize(&ctx, &selected)?;
    let style = enum_option(&options, "RelativeTimeFormat", "style", &["long", "short", "narrow"], "long")?;
    let numeric = enum_option(&options, "RelativeTimeFormat", "numeric", &["always", "auto"], "always")?;
    let settings = RelativeTimeFormatterOptions::default().with_numeric(if numeric == "auto" {
        Numeric::Auto
    } else {
        Numeric::Always
    });
    let prefs = locale.clone().into();
    let resolved = object!(&ctx; "locale" => locale.to_string(), "style" => style.as_str(), "numeric" => numeric,
        "numberingSystem" => "latn");
    use RelativeTimeFormatter as F;
    let constructors = match style.as_str() {
        "short" => [
            F::try_new_short_second,
            F::try_new_short_minute,
            F::try_new_short_hour,
            F::try_new_short_day,
            F::try_new_short_week,
            F::try_new_short_month,
            F::try_new_short_quarter,
            F::try_new_short_year,
        ],
        "narrow" => [
            F::try_new_narrow_second,
            F::try_new_narrow_minute,
            F::try_new_narrow_hour,
            F::try_new_narrow_day,
            F::try_new_narrow_week,
            F::try_new_narrow_month,
            F::try_new_narrow_quarter,
            F::try_new_narrow_year,
        ],
        _ => [
            F::try_new_long_second,
            F::try_new_long_minute,
            F::try_new_long_hour,
            F::try_new_long_day,
            F::try_new_long_week,
            F::try_new_long_month,
            F::try_new_long_quarter,
            F::try_new_long_year,
        ],
    };
    let format =
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, Coerced(value): Coerced<f64>, unit: String, parts: bool| {
            let singular = unit.strip_suffix('s').unwrap_or(&unit);
            let index = ["second", "minute", "hour", "day", "week", "month", "quarter", "year"]
                .iter()
                .position(|&unit| unit == singular)
                .ok_or_else(|| Exception::throw_range(&ctx, &format!("Invalid unit argument: {unit}")))?;
            let value: Decimal = value.to_string().parse().map_err(|_| {
                Exception::throw_range(&ctx, "Value need to be finite number for Intl.RelativeTimeFormat")
            })?;
            let formatter = constructors[index](prefs, settings)
                .map_err(|error| Exception::throw_range(&ctx, &error.to_string()))?;
            let formatted = Formatted::write(formatter.format(value), number::number_part);
            if parts {
                let array = formatted.array(&ctx)?;
                for part in array.iter::<Object>() {
                    let part = part?;
                    if part.get::<_, String>("type")? != "literal" {
                        part.set("unit", singular)?;
                    }
                }
                Ok::<_, rquickjs::Error>(array.into_value())
            } else {
                Ok(rquickjs::String::from_str(ctx, &formatted.string())?.into_value())
            }
        })?;
    Ok(object!(&ctx; "resolved" => resolved, "format" => format))
}

fn display_names<'js>(ctx: Ctx<'js>, selected: String, options: Value<'js>) -> Result<Object<'js>> {
    let locale = canonicalize(&ctx, &selected)?;
    let kind = enum_option(
        &options,
        "DisplayNames",
        "type",
        &["language", "region", "script", "currency", "calendar", "dateTimeField"],
        "",
    )?;
    if kind.is_empty() {
        return Err(Exception::throw_type(&ctx, "invalid_argument"));
    }
    let style = enum_option(&options, "DisplayNames", "style", &["long", "short", "narrow"], "long")?;
    let fallback = enum_option(&options, "DisplayNames", "fallback", &["code", "none"], "code")?;
    let language_display =
        enum_option(&options, "DisplayNames", "languageDisplay", &["dialect", "standard"], "dialect")?;
    let mut settings = DisplayNamesOptions::default();
    settings.style = Some(match style.as_str() {
        "short" => Style::Short,
        "narrow" => Style::Narrow,
        _ => Style::Long,
    });
    settings.fallback = if fallback == "none" { Fallback::None } else { Fallback::Code };
    settings.language_display =
        if language_display == "standard" { LanguageDisplay::Standard } else { LanguageDisplay::Dialect };
    let resolved = object!(&ctx; "locale" => locale.to_string(), "style" => style, "type" => kind.as_str(), "fallback" => fallback.as_str());
    if kind == "language" {
        resolved.set("languageDisplay", language_display)?;
    }
    let prefs = locale.into();
    let of = Function::new(ctx.clone(), move |ctx: Ctx<'js>, code: String| {
        let invalid = || Exception::throw_range(&ctx, "invalid_argument");
        let failure = |error: String| Exception::throw_range(&ctx, &error);
        let (canonical, result) = match kind.as_str() {
            "region" => {
                let region = code.parse::<icu_locale_core::subtags::Region>().map_err(|_| invalid())?;
                let formatter =
                    RegionDisplayNames::try_new(prefs, settings).map_err(|error| failure(error.to_string()))?;
                (region.to_string(), formatter.of(region).map(str::to_owned))
            }
            "script" => {
                let script = code.parse::<icu_locale_core::subtags::Script>().map_err(|_| invalid())?;
                let formatter =
                    ScriptDisplayNames::try_new(prefs, settings).map_err(|error| failure(error.to_string()))?;
                (script.to_string(), formatter.of(script).map(str::to_owned))
            }
            "language" => {
                let locale = canonicalize(&ctx, &code)?;
                let canonical = locale.to_string();
                let formatter = LocaleDisplayNamesFormatter::try_new(prefs, settings)
                    .map_err(|error| failure(error.to_string()))?;
                let rendered = formatter.of(&locale).into_owned();
                (canonical, (!rendered.is_empty()).then_some(rendered))
            }
            "currency" if code.len() == 3 && code.bytes().all(|byte| byte.is_ascii_alphabetic()) => {
                (code.to_ascii_uppercase(), None)
            }
            "calendar"
                if code
                    .split('-')
                    .all(|part| (3..=8).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_alphanumeric())) =>
            {
                (code.to_ascii_lowercase(), None)
            }
            "dateTimeField"
                if [
                    "era",
                    "year",
                    "quarter",
                    "month",
                    "weekOfYear",
                    "weekday",
                    "day",
                    "dayPeriod",
                    "hour",
                    "minute",
                    "second",
                    "timeZoneName",
                ]
                .contains(&code.as_str()) =>
            {
                (code, None)
            }
            _ => return Err(invalid()),
        };
        Ok::<_, rquickjs::Error>(result.or_else(|| (fallback == "code").then_some(canonical)))
    })?;
    Ok(object!(&ctx; "resolved" => resolved, "of" => of))
}

fn duration<'js>(ctx: Ctx<'js>, selected: String, options: Value<'js>) -> Result<Object<'js>> {
    let locale = canonicalize(&ctx, &selected)?;
    let style = enum_option(&options, "DurationFormat", "style", &["long", "short", "narrow", "digital"], "short")?;
    let mut settings = DurationFormatterOptions::default();
    settings.base = match style.as_str() {
        "long" => BaseStyle::Long,
        "narrow" => BaseStyle::Narrow,
        "digital" => BaseStyle::Digital,
        _ => BaseStyle::Short,
    };
    let validated = ValidatedDurationFormatterOptions::validate(settings)
        .map_err(|error| Exception::throw_range(&ctx, &error.to_string()))?;
    let formatter = DurationFormatter::try_new(locale.clone().into(), validated)
        .map_err(|error| Exception::throw_range(&ctx, &error.to_string()))?;
    let format = Function::new(ctx.clone(), move |ctx: Ctx<'js>, value: Value<'js>, parts: bool| {
        let mut sign = None;
        let mut any = false;
        let mut fields = [0; 10];
        for (index, key) in [
            "years",
            "months",
            "weeks",
            "days",
            "hours",
            "minutes",
            "seconds",
            "milliseconds",
            "microseconds",
            "nanoseconds",
        ]
        .iter()
        .enumerate()
        {
            let field = option(&value, key)?;
            if field.is_undefined() {
                continue;
            }
            any = true;
            let number = field.get::<Coerced<f64>>()?.0;
            if !number.is_finite() || number.fract() != 0.0 || number.abs() > 9_007_199_254_740_991.0 {
                return Err(Exception::throw_range(&ctx, "Duration properties must be integers"));
            }
            fields[index] = number.abs() as u64;
            if number != 0.0 {
                let negative = number.is_sign_negative();
                if sign.is_some_and(|sign| sign != negative) {
                    return Err(Exception::throw_range(&ctx, "Duration properties must have the same sign"));
                }
                sign = Some(negative);
            }
        }
        if !any {
            return Err(Exception::throw_type(&ctx, "Invalid duration"));
        }
        let [years, months, weeks, days, hours, minutes, seconds, milliseconds, microseconds, nanoseconds] = fields;
        let mut value = Duration::new();
        value.sign = if sign == Some(true) { DurationSign::Negative } else { DurationSign::Positive };
        value.years = years;
        value.months = months;
        value.weeks = weeks;
        value.days = days;
        value.hours = hours;
        value.minutes = minutes;
        value.seconds = seconds;
        value.milliseconds = milliseconds;
        value.microseconds = microseconds;
        value.nanoseconds = nanoseconds;
        let formatted = Formatted::write(formatter.format(&value), number::number_part);
        if parts {
            Ok::<_, rquickjs::Error>(formatted.array(&ctx)?.into_value())
        } else {
            Ok(rquickjs::String::from_str(ctx, &formatted.string())?.into_value())
        }
    })?;
    let resolved = object!(&ctx; "locale" => locale.to_string(), "style" => style, "numberingSystem" => "latn");
    Ok(object!(&ctx; "resolved" => resolved, "format" => format))
}

fn supported_values<'js>(ctx: Ctx<'js>, key: String) -> Result<Array<'js>> {
    let time_zones;
    let values: &[&str] = match key.as_str() {
        "calendar" => &[
            "buddhist",
            "chinese",
            "coptic",
            "dangi",
            "ethioaa",
            "ethiopic",
            "gregory",
            "hebrew",
            "indian",
            "islamic",
            "islamic-civil",
            "islamic-rgsa",
            "islamic-tbla",
            "islamic-umalqura",
            "iso8601",
            "japanese",
            "persian",
            "roc",
        ],
        "collation" => &[
            "big5han", "compat", "dict", "ducet", "emoji", "eor", "gb2312", "phonebk", "phonetic", "pinyin",
            "searchjl", "stroke", "trad", "unihan", "zhuyin",
        ],
        "currency" => &[
            "AED", "ARS", "AUD", "BRL", "CAD", "CHF", "CNY", "CZK", "DKK", "EUR", "GBP", "HKD", "HUF", "IDR", "ILS",
            "INR", "ISK", "JPY", "KRW", "MXN", "MYR", "NOK", "NZD", "PHP", "PLN", "RON", "SAR", "SEK", "SGD", "THB",
            "TRY", "TWD", "USD", "VND", "ZAR",
        ],
        "numberingSystem" => &[
            "arab", "arabext", "beng", "deva", "fullwide", "gujr", "guru", "hanidec", "khmr", "knda", "laoo", "latn",
            "mlym", "mymr", "orya", "tamldec", "telu", "thai", "tibt",
        ],
        "timeZone" => {
            time_zones = jiff::tz::db().available().map(|name| name.to_string()).collect::<Vec<_>>();
            let array = Array::new(ctx.clone())?;
            for (index, value) in time_zones.into_iter().enumerate() {
                array.set(index, value)?;
            }
            return Ok(array);
        }
        "unit" => number::UNITS,
        _ => return Err(Exception::throw_range(&ctx, &format!("Invalid key : {key}"))),
    };
    let array = Array::new(ctx.clone())?;
    for (index, value) in values.iter().enumerate() {
        array.set(index, *value)?;
    }
    Ok(array)
}

pub(super) fn register<'js>(ctx: &Ctx<'js>, native: &Object<'js>) -> Result<()> {
    native.set("relativeTime", Function::new(ctx.clone(), relative_time)?)?;
    native.set("displayNames", Function::new(ctx.clone(), display_names)?)?;
    native.set("duration", Function::new(ctx.clone(), duration)?)?;
    native.set("supportedValues", Function::new(ctx.clone(), supported_values)?)
}
