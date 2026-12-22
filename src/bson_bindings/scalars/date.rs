use std::sync::LazyLock;

use regex::Regex;
use rquickjs::{function::Rest, Constructor, Ctx, Object, Result, Value};

use super::super::{argument, call};
use crate::errors::invalid as invalid_input;

pub(super) fn iso_date<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    static ISO_DATE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^(?<Y>[0-9]{4})-?(?<M>[0-9]{2})-?(?<D>[0-9]{2})",
            r"(?:[T ](?<h>[0-9]{2})(?::?(?<m>[0-9]{2})(?::?(?<s>[0-9]{2})(?:\.(?<ms>[0-9]+))?)?)?",
            r"(?<tz>Z|[+-][0-9]{2}:?(?:[0-9]{2})?)?)?$"
        ))
        .unwrap()
    });
    static OFFSET: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([+-])([0-9]{2}):?([0-9]{2})$").unwrap());
    let input = argument(&ctx, &args, 0);
    let date: Constructor = crate::js::Intrinsics::get(&ctx)?.date()?;
    if input.is_undefined() {
        return date.construct(());
    }
    let Some(text) = input.as_string() else { return date.construct((input,)) };
    let text = text.to_string()?;
    if let Some(parts) = ISO_DATE.captures(&text) {
        let n = |name| parts.name(name).and_then(|text| text.as_str().parse::<i32>().ok()).unwrap_or_default();
        let (year, month, day, hour, minute, seconds) = (n("Y"), n("M"), n("D"), n("h"), n("m"), n("s"));
        let fraction = parts.name("ms").map(|part| part.as_str()).unwrap_or_default();
        let ms = fraction
            .bytes()
            .chain(std::iter::repeat(b'0'))
            .take(3)
            .fold(0, |ms, digit| ms * 10 + i32::from(digit - b'0'));
        // 24:00:00 names the end of the day. No later time does.
        let valid_time = minute <= 59 && seconds <= 59 && (hour <= 23 || (hour, minute, seconds, ms) == (24, 0, 0, 0));
        if (1..=12).contains(&month) && (1..=31).contains(&day) && valid_time {
            let value: Object = date.construct((0,))?;
            call::<Value>(&value, "setUTCFullYear", (year, month - 1, day))?;
            call::<Value>(&value, "setUTCHours", (hour, minute, seconds, ms))?;
            let mut time: f64 = call(&value, "getTime", ())?;
            if let Some(tz) = parts.name("tz").filter(|text| text.as_str() != "Z") {
                if let Some(offset) = OFFSET.captures(tz.as_str()) {
                    let hours = offset[2].parse::<i32>().unwrap_or_default();
                    let minutes = offset[3].parse::<i32>().unwrap_or_default();
                    let direction = if &offset[1] == "-" { 1 } else { -1 };
                    if hours <= 23 && minutes <= 59 {
                        time += f64::from(direction * (hours * 60 + minutes) * 60_000);
                    } else {
                        time = f64::NAN;
                    }
                } else {
                    time = f64::NAN;
                }
            }
            if (-62_167_219_200_000.0..=253_402_300_799_999.0).contains(&time) {
                return date.construct((time,));
            }
        }
    }
    let json: Object = ctx.globals().get("JSON")?;
    let text: String = call(&json, "stringify", (input,))?;
    Err(invalid_input(&ctx, format!("{text} is not a valid ISODate")))
}
