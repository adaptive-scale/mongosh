//! Locale-sensitive number and calendar formatting for shell scripts.

use fixed_decimal::{Decimal, SignedRoundingMode, UnsignedRoundingMode};
use icu_datetime::{
    fieldsets::{zone::SpecificLong, YMD},
    input::{Date, DateTime, Time, TimeZone, UtcOffset},
    options::{Alignment, YearStyle},
    DateTimeFormatter, NoCalendarFormatter,
};
use icu_decimal::{options::GroupingStrategy, DecimalFormatter};
use icu_locale_core::Locale;
use rquickjs::{
    function::{Rest, This},
    object::Property,
    Coerced, Constructor, Ctx, Exception, Function, Object, Result, Value,
};
use writeable::Writeable;

use crate::js::{argument, call, method, object};

fn default_locale() -> Locale {
    for name in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        let Ok(value) = std::env::var(name) else { continue };
        if value.is_empty() {
            continue;
        }
        let name = value.split(['.', '@']).next().unwrap_or_default().replace('_', "-");
        if !matches!(name.as_str(), "C" | "POSIX") {
            if let Ok(locale) = name.parse() {
                return locale;
            }
        }
        break;
    }
    "en-US".parse().expect("valid default locale")
}

fn locale(value: Value<'_>) -> Result<Locale> {
    let candidate = if let Some(array) = value.as_array() { array.get(0)? } else { value };
    if candidate.is_undefined() {
        return Ok(default_locale());
    }
    let text = candidate.get::<Coerced<String>>()?.0;
    text.parse().map_err(|_| Exception::throw_range(candidate.ctx(), "Incorrect locale information provided"))
}

fn option<'js>(options: &Value<'js>, key: &str) -> Result<Value<'js>> {
    match options.as_object() {
        Some(options) => options.get(key),
        None => Ok(Value::new_undefined(options.ctx().clone())),
    }
}

fn digits(options: &Value<'_>, key: &str, fallback: i16, max: i16) -> Result<i16> {
    let value = option(options, key)?;
    if value.is_undefined() {
        return Ok(fallback);
    }
    let number = value.get::<Coerced<f64>>()?.0;
    if !(0.0..=f64::from(max)).contains(&number) {
        return Err(Exception::throw_range(options.ctx(), &format!("{key} value is out of range")));
    }
    Ok(number as i16)
}

fn number_format(value: Value<'_>, locale: Locale, options: Value<'_>) -> Result<String> {
    let ctx = value.ctx();
    let number = if value.is_big_int() { None } else { Some(value.get::<Coerced<f64>>()?.0) };
    let style: Value = option(&options, "style")?;
    let style = if style.is_undefined() { "decimal".to_owned() } else { style.get::<Coerced<String>>()?.0 };
    let currency = if style == "currency" {
        let code = option(&options, "currency")?;
        if code.is_undefined() {
            return Err(Exception::throw_type(ctx, "Currency code is required with currency style"));
        }
        let code = code.get::<Coerced<String>>()?.0.to_ascii_uppercase();
        if code.len() != 3 || !code.bytes().all(|byte| byte.is_ascii_alphabetic()) {
            return Err(Exception::throw_range(ctx, &format!("Invalid currency code : {code}")));
        }
        Some(code)
    } else {
        None
    };
    let lang = locale.id.language.as_str();
    let currency_digits = match currency.as_deref() {
        Some("JPY" | "KRW") => 0,
        Some(_) => 2,
        None => 0,
    };
    let default_maximum = if style == "decimal" { 3 } else { currency_digits };
    let minimum = digits(&options, "minimumFractionDigits", currency_digits, 100)?;
    let maximum = digits(&options, "maximumFractionDigits", default_maximum.max(minimum), 100)?;
    if minimum > maximum {
        return Err(Exception::throw_range(ctx, "maximumFractionDigits value is out of range"));
    }
    let use_grouping = option(&options, "useGrouping")?;
    let grouping = match (use_grouping.as_bool(), use_grouping.as_string()) {
        (Some(false), _) => GroupingStrategy::Never,
        (_, Some(text)) if text.to_string()? == "min2" => GroupingStrategy::Min2,
        _ => GroupingStrategy::Auto,
    };
    let formatter = DecimalFormatter::try_new(locale.clone().into(), grouping.into())
        .map_err(|error| Exception::throw_range(ctx, &error.to_string()))?;
    let formatted = if let Some(n) = number.filter(|n| !n.is_finite()) {
        if n.is_nan() {
            "NaN"
        } else if n < 0.0 {
            "-∞"
        } else {
            "∞"
        }
        .to_owned()
    } else {
        let text = if let Some(n) = number {
            if n == 0.0 && n.is_sign_negative() {
                "-0".to_owned()
            } else {
                n.to_string()
            }
        } else {
            value.get::<Coerced<String>>()?.0
        };
        let mut decimal: Decimal = text.parse().map_err(|_| Exception::throw_range(ctx, "Number is out of range"))?;
        if style == "percent" {
            decimal.multiply_pow10(2);
        }
        decimal.round_with_mode(-maximum, SignedRoundingMode::Unsigned(UnsignedRoundingMode::HalfExpand));
        decimal.trim_end();
        decimal.pad_end(-minimum);
        let integer = digits(&options, "minimumIntegerDigits", 1, 21)?.max(1);
        decimal.pad_start(integer);
        formatter.format(&decimal).write_to_string().into_owned()
    };
    if let Some(code) = currency {
        let symbol = match (code.as_str(), lang) {
            ("EUR", _) => "€",
            ("USD", "en") => "$",
            ("USD", "fr") => "$US",
            ("USD", _) => "$",
            ("GBP", _) => "£",
            ("JPY", "ja") => "￥",
            ("JPY", _) => "¥",
            _ => &code,
        };
        let display = option(&options, "currencyDisplay")?;
        let symbol =
            if display.as_string().is_some_and(|s| s.to_string().is_ok_and(|s| s == "code")) { &code } else { symbol };
        if matches!(lang, "de" | "fr") {
            Ok(format!("{formatted}\u{a0}{symbol}"))
        } else {
            let (sign, number) = formatted.strip_prefix('-').map_or(("", formatted.as_str()), |n| ("-", n));
            let space = if symbol.bytes().all(|byte| byte.is_ascii_alphabetic()) { "\u{a0}" } else { "" };
            Ok(format!("{sign}{symbol}{space}{number}"))
        }
    } else if style == "percent" {
        let space = if matches!(lang, "de" | "fr") { "\u{a0}" } else { "" };
        Ok(format!("{formatted}{space}%"))
    } else {
        Ok(formatted)
    }
}

fn date_format<'js>(ctx: &Ctx<'js>, value: Value<'js>, locale: Locale, options: Value<'js>) -> Result<String> {
    let ctor: Constructor = ctx.globals().get("Date")?;
    let date: Object = if value.is_undefined() { ctor.construct(())? } else { ctor.construct((value,))? };
    let time: f64 = call(&date, "getTime", ())?;
    if !time.is_finite() {
        return Err(Exception::throw_range(ctx, "Invalid time value"));
    }
    let zone: Value = option(&options, "timeZone")?;
    let utc = if let Some(zone) = zone.as_string() {
        let zone = zone.to_string()?;
        if !matches!(zone.as_str(), "UTC" | "Etc/UTC" | "GMT") {
            return Err(Exception::throw_range(ctx, &format!("Unsupported time zone: {zone}")));
        }
        true
    } else {
        false
    };
    let year: i32 = call(&date, if utc { "getUTCFullYear" } else { "getFullYear" }, ())?;
    let month: u8 = call(&date, if utc { "getUTCMonth" } else { "getMonth" }, ())?;
    let day: u8 = call(&date, if utc { "getUTCDate" } else { "getDate" }, ())?;
    let input =
        Date::try_new_iso(year, month + 1, day).map_err(|error| Exception::throw_range(ctx, &error.to_string()))?;
    let month = option(&options, "month")?.as_string().map(|value| value.to_string()).transpose()?;
    let day = option(&options, "day")?.as_string().map(|value| value.to_string()).transpose()?;
    let fields = match month.as_deref() {
        Some("long") => YMD::long(),
        Some("short") => YMD::medium(),
        _ => YMD::short(),
    }
    .with_year_style(YearStyle::Full);
    let fields = if month.as_deref() == Some("2-digit") || day.as_deref() == Some("2-digit") {
        fields.with_alignment(Alignment::Column)
    } else {
        fields
    };
    let formatter = DateTimeFormatter::try_new(locale.into(), fields)
        .map_err(|error| Exception::throw_range(ctx, &error.to_string()))?;
    Ok(formatter.format(&input).write_to_string().into_owned())
}

pub fn register<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let global = ctx.globals();
    register_date_strings(ctx)?;
    let number: Object = global.get("Number")?;
    let proto: Object = number.get("prototype")?;
    method(&proto, "toLocaleString", 0, |This(receiver): This<Value<'js>>, Rest(args)| {
        let ctx = receiver.ctx().clone();
        let proto: Object = ctx.globals().get::<_, Object>("Number")?.get("prototype")?;
        let value: Value = proto.get::<_, Function>("valueOf")?.call((This(receiver),))?;
        number_format(value, locale(argument(&ctx, &args, 0))?, argument(&ctx, &args, 1))
    })?;
    let intl = Object::new(ctx.clone())?;
    for (name, date) in [("NumberFormat", false), ("DateTimeFormat", true)] {
        let ctor = Function::new(ctx.clone(), move |ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>| {
            let selected = locale(argument(&ctx, &args, 0))?.to_string();
            let options = argument(&ctx, &args, 1);
            let formatter = Object::new(ctx.clone())?;
            formatter.prop("_locale", Property::from(selected))?;
            formatter.prop("_options", Property::from(options))?;
            method(&formatter, "format", 1, move |This(formatter): This<Object<'js>>, Rest(args)| {
                let ctx = formatter.ctx();
                let locale = formatter.get::<_, String>("_locale")?.parse().expect("validated locale");
                let input = argument(ctx, &args, 0);
                let options = formatter.get("_options")?;
                if date {
                    date_format(ctx, input, locale, options)
                } else {
                    number_format(input, locale, options)
                }
            })?;
            method(&formatter, "resolvedOptions", 0, |This(formatter): This<Object<'js>>| {
                Ok::<_, rquickjs::Error>(object!(formatter.ctx(); "locale" => formatter.get::<_, String>("_locale")?))
            })?;
            Ok::<_, rquickjs::Error>(formatter)
        })?
        .with_name(name)?
        .with_constructor(true);
        intl.set(name, ctor)?;
    }
    global.set("Intl", intl)
}

fn system_time_zone() -> Option<String> {
    let path = std::env::var("TZ")
        .ok()
        .filter(|value| !value.is_empty())
        .or_else(|| std::fs::read_link("/etc/localtime").ok()?.into_os_string().into_string().ok())?;
    let zone = path.strip_prefix(':').unwrap_or(&path);
    Some(zone.rsplit_once("/zoneinfo/").map_or(zone, |(_, id)| id).to_owned())
}

fn register_date_strings<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let prototype: Object = ctx.globals().get::<_, Object>("Date")?.get("prototype")?;
    let intrinsics = Object::new(ctx.clone())?;
    for key in [
        "toString",
        "toTimeString",
        "getTimezoneOffset",
        "getFullYear",
        "getMonth",
        "getDate",
        "getHours",
        "getMinutes",
        "getSeconds",
    ] {
        intrinsics.set(key, prototype.get::<_, Function>(key)?)?;
    }
    crate::engine::msh(ctx).prop("dateStringIntrinsics", Property::from(intrinsics))?;
    for key in ["toString", "toTimeString"] {
        method(&prototype, key, 0, move |This(date): This<Value<'js>>| date_string(date, key))?;
    }
    Ok(())
}

fn date_string(date: Value<'_>, key: &str) -> Result<String> {
    let ctx = date.ctx();
    let intrinsics: Object = crate::engine::msh(ctx).get("dateStringIntrinsics")?;
    let call_date = |name| intrinsics.get::<_, Function>(name)?.call((This(date.clone()),));
    let text: String = call_date(key)?;
    if text == "Invalid Date" {
        return Ok(text);
    }
    let offset: i32 = date_part(&intrinsics, &date, "getTimezoneOffset")?;
    let time_zone = system_time_zone();
    let zone_name = time_zone.as_deref().unwrap_or(if offset == 0 { "Etc/UTC" } else { "Etc/Unknown" });
    let parts = || -> Result<DateTime<_>> {
        let year = date_part::<i32>(&intrinsics, &date, "getFullYear")?;
        let month = date_part::<u8>(&intrinsics, &date, "getMonth")? + 1;
        let day = date_part::<u8>(&intrinsics, &date, "getDate")?;
        let hour = date_part::<u8>(&intrinsics, &date, "getHours")?;
        let minute = date_part::<u8>(&intrinsics, &date, "getMinutes")?;
        let second = date_part::<u8>(&intrinsics, &date, "getSeconds")?;
        let date =
            Date::try_new_iso(year, month, day).map_err(|error| Exception::throw_range(ctx, &error.to_string()))?;
        let time =
            Time::try_new(hour, minute, second, 0).map_err(|error| Exception::throw_range(ctx, &error.to_string()))?;
        Ok(DateTime { date, time })
    };
    let zone = TimeZone::from_iana_id(zone_name)
        .with_offset(UtcOffset::try_from_seconds(-offset * 60).ok())
        .at_date_time(parts()?);
    let formatter = NoCalendarFormatter::try_new("en".parse::<Locale>().expect("valid locale").into(), SpecificLong)
        .map_err(|error| Exception::throw_range(ctx, &error.to_string()))?;
    Ok(format!("{text} ({})", formatter.format(&zone).write_to_string()))
}

fn date_part<'js, T: rquickjs::FromJs<'js>>(intrinsics: &Object<'js>, date: &Value<'js>, name: &str) -> Result<T> {
    intrinsics.get::<_, Function>(name)?.call((This(date.clone()),))
}
