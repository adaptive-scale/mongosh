//! Locale-sensitive number and calendar formatting for shell scripts.

use icu_datetime::{
    fieldsets::zone::SpecificLong,
    input::{Date, DateTime, Time, TimeZone, UtcOffset},
    NoCalendarFormatter,
};
use icu_locale_core::Locale;
use rquickjs::{function::This, object::Property, Coerced, Ctx, Exception, Function, Object, Result, Value};
use writeable::Writeable;

use crate::js::{install, js_state, method, number::to_i32, state, Builtin};

mod date;
mod extra;
mod number;
pub(crate) mod order;
mod parts;
mod text;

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
        return Err(Exception::throw_range(options.ctx(), &format!("{key} value is out of range.")));
    }
    Ok(i16::try_from(to_i32(number)).unwrap_or(max))
}

pub(crate) fn register<'js>(ctx: &Ctx<'js>) -> Result<()> {
    register_date_strings(ctx)?;
    let intl = Object::new(ctx.clone())?;
    text::register(ctx, &intl)?;

    let native = Object::new(ctx.clone())?;
    native.set("numberFormat", Function::new(ctx.clone(), number::formatter)?)?;
    native.set(
        "dateFormatter",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, selected: String, options: Value<'js>, default: String| {
            let locale = text::canonicalize(&ctx, &selected)?;
            let defaults = match default.as_str() {
                "time" => date::Defaults::Time,
                "all" => date::Defaults::DateTime,
                _ => date::Defaults::Date,
            };
            let settings = std::rc::Rc::new(date::Settings::new(&ctx, locale, options, defaults)?);
            let resolved = settings.resolved(&ctx)?;
            let range_settings = settings.clone();
            let range = Function::new(ctx.clone(), move |start: Value<'js>, end: Value<'js>| {
                range_settings.format_range(start, end)
            })?;
            let format = Function::new(ctx.clone(), move |value: Value<'js>, parts: bool| {
                let ctx = value.ctx().clone();
                let formatted = settings.format(value)?;
                if parts {
                    Ok::<_, rquickjs::Error>(formatted.array(&ctx)?.into_value())
                } else {
                    Ok(rquickjs::String::from_str(ctx, &date::display(&formatted))?.into_value())
                }
            })?;
            Ok::<_, rquickjs::Error>(
                crate::js::object!(&ctx; "resolved" => resolved, "range" => range, "format" => format),
            )
        })?,
    )?;
    extra::register(ctx, &native)?;
    let initialize: Function = ctx.eval(include_str!("locale/formatters.js"))?;
    initialize.call::<_, ()>((intl.clone(), native, default_locale().to_string()))?;
    ctx.globals().prop("Intl", Property::from(intl).configurable().writable())
}

fn system_time_zone() -> Option<String> {
    let path = std::env::var("TZ")
        .ok()
        .filter(|value| !value.is_empty())
        .or_else(|| std::fs::read_link("/etc/localtime").ok()?.into_os_string().into_string().ok())?;
    let zone = path.strip_prefix(':').unwrap_or(&path);
    Some(zone.rsplit_once("/zoneinfo/").map_or(zone, |(_, id)| id).to_owned())
}

/// The engine's own Date methods, which `date_string` builds on.
struct DateMethods<'js>(Object<'js>);

js_state!(DateMethods);

fn register_date_strings<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let prototype: Object = Builtin::Date.get::<Object>(ctx)?.get("prototype")?;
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
    install(ctx, DateMethods(intrinsics))?;
    for key in ["toString", "toTimeString"] {
        method(&prototype, key, 0, move |This(date): This<Value<'js>>| date_string(date, key))?;
    }
    Ok(())
}

fn date_string(date: Value<'_>, key: &str) -> Result<String> {
    let ctx = date.ctx();
    let intrinsics = state::<DateMethods>(ctx).0.clone();
    let call_date = |name| intrinsics.get::<_, Function>(name)?.call((This(date.clone()),));
    let text: String = call_date(key)?;
    if text == "Invalid Date" {
        return Ok(text);
    }
    let offset: i32 = date_part(&intrinsics, &date, "getTimezoneOffset")?;
    let time_zone = system_time_zone();
    let zone_name = time_zone.as_deref().unwrap_or(if offset == 0 { "Etc/UTC" } else { "Etc/Unknown" });
    let parts = || -> Result<DateTime<_>> {
        // The zone name library covers four-digit years. The calendar repeats
        // every 400 years, so an earlier year with the same dates gives the name.
        let year = match date_part::<i32>(&intrinsics, &date, "getFullYear")? {
            year @ 10_000.. => 9_600 + year % 400,
            year @ ..=-10_000 => -9_600 + year.rem_euclid(400),
            year => year,
        };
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
