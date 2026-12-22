//! Date and time field selection and IANA timezone conversion.

use icu_datetime::{
    fieldbag::DateTimeFieldBag, fieldsets::enums::CompositeFieldSet, preferences::HourCycle, range::DateRangeFormatter,
    DateTimeFormatter, DateTimeFormatterPreferences,
};
use icu_locale_core::Locale;
use jiff::{tz::TimeZone, Timestamp, Zoned};
use rquickjs::{Coerced, Ctx, Exception, Object, Result, Value};
use writeable::Writeable;

use super::{digits, option, parts::Formatted, text::enum_option};
use crate::js::object;

#[derive(Clone, Copy)]
pub(super) enum Defaults {
    Date,
    Time,
    DateTime,
}

// Zone conversion supports years up to 9999. The calendar repeats every 400
// years, so a later date is formatted in an earlier cycle and its year restored.
const CYCLE_YEARS: i32 = 400;
const CYCLE_MS: f64 = 146_097.0 * 86_400_000.0;
const SUPPORTED_MS: f64 = 250_000_000_000_000.0;
const MAX_DATE_MS: f64 = 8_640_000_000_000_000.0;

struct Moment {
    zoned: Zoned,
    skipped_years: i32,
}

pub(super) struct Settings {
    locale: Locale,
    zone: TimeZone,
    zone_name: String,
    fields: CompositeFieldSet,
    resolved: Vec<(&'static str, String)>,
    hour12: Option<bool>,
}

impl Settings {
    pub(super) fn new(ctx: &Ctx<'_>, locale: Locale, options: Value<'_>, defaults: Defaults) -> Result<Self> {
        let zone_option = option(&options, "timeZone")?;
        let (zone, zone_name) = if zone_option.is_undefined() {
            let zone = TimeZone::system();
            let name = zone.iana_name().unwrap_or("UTC").to_owned();
            (zone, name)
        } else {
            let name = zone_option.get::<Coerced<String>>()?.0;
            let zone = TimeZone::get(&name)
                .map_err(|_| Exception::throw_range(ctx, &format!("Invalid time zone specified: {name}")))?;
            let name = zone.iana_name().unwrap_or(&name).to_owned();
            (zone, name)
        };
        let zone_name =
            if matches!(zone_name.as_str(), "Etc/UTC" | "Etc/GMT" | "GMT") { "UTC".into() } else { zone_name };

        let mut skeleton = String::new();
        let mut resolved = Vec::new();
        let date_fields: &[(&str, &[(&str, &str)])] = &[
            ("weekday", &[("narrow", "EEEEE"), ("short", "EEE"), ("long", "EEEE")]),
            ("era", &[("narrow", "GGGGG"), ("short", "G"), ("long", "GGGG")]),
            ("year", &[("numeric", "y"), ("2-digit", "yy")]),
            ("month", &[("numeric", "M"), ("2-digit", "MM"), ("narrow", "MMMMM"), ("short", "MMM"), ("long", "MMMM")]),
            ("day", &[("numeric", "d"), ("2-digit", "dd")]),
        ];
        let time_fields: &[(&str, &[(&str, &str)])] = &[
            ("dayPeriod", &[("narrow", "BBBBB"), ("short", "B"), ("long", "BBBB")]),
            ("hour", &[("numeric", "j"), ("2-digit", "jj")]),
            ("minute", &[("numeric", "m"), ("2-digit", "mm")]),
            ("second", &[("numeric", "s"), ("2-digit", "ss")]),
        ];
        let zone_fields: &[(&str, &str)] = &[
            ("short", "z"),
            ("long", "zzzz"),
            ("shortOffset", "O"),
            ("longOffset", "OOOO"),
            ("shortGeneric", "v"),
            ("longGeneric", "vvvv"),
        ];
        let styles = ["full", "long", "medium", "short"];
        let date_style = enum_option(&options, "DateTimeFormat", "dateStyle", &styles, "")?;
        let time_style = enum_option(&options, "DateTimeFormat", "timeStyle", &styles, "")?;
        let zone_style = enum_option(
            &options,
            "DateTimeFormat",
            "timeZoneName",
            &zone_fields.iter().map(|(key, _)| *key).collect::<Vec<_>>(),
            "",
        )?;
        let fractional_seconds = digits(&options, "fractionalSecondDigits", 0, 3)?;
        for (key, values) in date_fields.iter().chain(time_fields) {
            let selected = enum_option(
                &options,
                "DateTimeFormat",
                key,
                &values.iter().map(|(option, _)| *option).collect::<Vec<_>>(),
                "",
            )?;
            if !selected.is_empty() {
                let pattern = values.iter().find(|(option, _)| *option == selected).expect("validated date field").1;
                skeleton.push_str(pattern);
                resolved.push((*key, selected));
            }
        }
        let has_styles = !date_style.is_empty() || !time_style.is_empty();
        if has_styles && (!skeleton.is_empty() || !zone_style.is_empty() || fractional_seconds > 0) {
            return Err(Exception::throw_type(ctx, "Can't set component options when dateStyle or timeStyle is used"));
        }
        if has_styles {
            if !date_style.is_empty() {
                skeleton.push_str(match date_style.as_str() {
                    "full" => "EEEEyMMMMd",
                    "long" => "yMMMMd",
                    "medium" => "yMMMd",
                    _ => "yMd",
                });
                resolved.push(("dateStyle", date_style));
            }
            if !time_style.is_empty() {
                skeleton.push_str(match time_style.as_str() {
                    "full" => "jmmsszzzz",
                    "long" => "jmmssz",
                    "medium" => "jmmss",
                    _ => "jmm",
                });
                resolved.push(("timeStyle", time_style));
            }
        } else {
            if skeleton.is_empty() && fractional_seconds == 0 {
                if matches!(defaults, Defaults::Date | Defaults::DateTime) {
                    skeleton.push_str("yMd");
                    resolved.extend([
                        ("year", "numeric".into()),
                        ("month", "numeric".into()),
                        ("day", "numeric".into()),
                    ]);
                }
                if matches!(defaults, Defaults::Time | Defaults::DateTime) {
                    skeleton.push_str("jmmss");
                    resolved.extend([
                        ("hour", "numeric".into()),
                        ("minute", "2-digit".into()),
                        ("second", "2-digit".into()),
                    ]);
                }
            }
            if fractional_seconds > 0 {
                skeleton.extend(std::iter::repeat_n('S', fractional_seconds as usize));
            }
            if let Some((_, zone_pattern)) = zone_fields.iter().find(|(key, _)| *key == zone_style) {
                skeleton.push_str(zone_pattern);
                resolved.push(("timeZoneName", zone_style));
            }
        }
        let hour12 = option(&options, "hour12")?;
        let hour12 = if hour12.is_undefined() { None } else { Some(hour12.get::<Coerced<bool>>()?.0) };
        let fields = DateTimeFieldBag::try_from_skeleton(&skeleton)
            .map_err(|error| Exception::throw_range(ctx, &error.to_string()))?
            .to_field_set_builder()
            .build_composite()
            .map_err(|error| Exception::throw_range(ctx, &error.to_string()))?;
        Ok(Self { locale, zone, zone_name, fields, resolved, hour12 })
    }

    fn preferences(&self) -> DateTimeFormatterPreferences {
        let mut prefs: DateTimeFormatterPreferences = self.locale.clone().into();
        if let Some(hour12) = self.hour12 {
            prefs.hour_cycle = Some(if hour12 { HourCycle::H12 } else { HourCycle::H23 });
        }
        prefs
    }

    fn input(&self, value: &Value<'_>) -> Result<Moment> {
        let mut skipped_years = 0;
        let timestamp = if value.is_undefined() {
            Timestamp::now()
        } else {
            let ms = value.get::<Coerced<f64>>()?.0;
            if ms.is_nan() || ms.abs() > MAX_DATE_MS {
                return Err(Exception::throw_range(value.ctx(), "Invalid time value"));
            }
            let cycles = ((ms.abs() - SUPPORTED_MS) / CYCLE_MS).ceil().max(0.0);
            skipped_years = cycles as i32 * CYCLE_YEARS;
            Timestamp::from_millisecond((ms - cycles.copysign(ms) * CYCLE_MS) as i64)
                .map_err(|_| Exception::throw_range(value.ctx(), "Invalid time value"))?
        };
        Ok(Moment { zoned: timestamp.to_zoned(self.zone.clone()), skipped_years })
    }

    pub(super) fn format(&self, value: Value<'_>) -> Result<Formatted> {
        let Moment { zoned, skipped_years } = self.input(&value)?;
        let ctx = value.ctx();
        let formatter = self.formatter(ctx)?;
        let mut output = Formatted::write(formatter.format(&zoned), date_part);
        if skipped_years != 0 {
            let year = i32::from(zoned.year());
            let year_of_era = if year > 0 { year } else { 1 - year };
            let mut options = icu_decimal::options::DecimalFormatterOptions::default();
            options.grouping_strategy = Some(icu_decimal::options::GroupingStrategy::Never);
            let decimal = icu_decimal::DecimalFormatter::try_new(self.locale.clone().into(), options)
                .map_err(|error| Exception::throw_range(ctx, &error.to_string()))?;
            let text = |year: i32| decimal.format(&year.into()).write_to_string().into_owned();
            // A two-digit year is the same in every cycle.
            output.replace("year", &text(year_of_era), &text(year_of_era + skipped_years));
        }
        // The ISO-shaped locale pattern keeps its fixed field widths. For
        // other component formats, a numeric day or month has no leading zero.
        let iso_date = matches!(
            output.parts(),
            [("year", _), ("literal", first), ("month", _), ("literal", second), ("day", _), ..]
                if first == "-" && second == "-"
        );
        if !iso_date {
            let numeric_date_fields =
                self.resolved.iter().filter(|(key, style)| matches!(*key, "day" | "month") && style == "numeric");
            let mut fields = numeric_date_fields.peekable();
            if fields.peek().is_some() {
                let decimal = icu_decimal::DecimalFormatter::try_new(self.locale.clone().into(), Default::default())
                    .map_err(|error| Exception::throw_range(ctx, &error.to_string()))?;
                let zero = decimal.format(&0.into()).write_to_string().into_owned();
                for (field, _) in fields {
                    output.unpad(field, &zero);
                }
            }
        }
        Ok(output)
    }

    fn formatter(&self, ctx: &Ctx<'_>) -> Result<DateTimeFormatter<CompositeFieldSet>> {
        DateTimeFormatter::try_new(self.preferences(), self.fields)
            .map_err(|error| Exception::throw_range(ctx, &error.to_string()))
    }

    pub(super) fn format_range(&self, start: Value<'_>, end: Value<'_>) -> Result<String> {
        let ctx = start.ctx();
        if start.is_undefined() || end.is_undefined() {
            return Err(Exception::throw_type(ctx, "Invalid time value"));
        }
        let (start, end) = (self.input(&start)?, self.input(&end)?);
        if start.skipped_years != 0 || end.skipped_years != 0 {
            return Err(Exception::throw_range(ctx, "Invalid time value"));
        }
        let (start, end) = (start.zoned, end.zoned);
        if start.timestamp() > end.timestamp() {
            return Err(Exception::throw_range(ctx, "Invalid time value"));
        }
        let formatter = DateRangeFormatter::try_new(self.preferences(), self.fields)
            .map_err(|error| Exception::throw_range(ctx, &error.to_string()))?;
        let range = Formatted::write(formatter.format(&start, &end), date_part).string();
        if !self.resolved.iter().all(|(field, _)| matches!(*field, "month" | "day"))
            || (start.year(), start.month()) != (end.year(), end.month())
        {
            return Ok(range);
        }
        // ICU uses a full range fallback when data for a field set is
        // missing. For a month/day range, keep the shared month on one side.
        let formatter = self.formatter(ctx)?;
        let first = Formatted::write(formatter.format(&start), date_part);
        let last = Formatted::write(formatter.format(&end), date_part);
        let first_text = first.string();
        let last_text = last.string();
        let Some(separator) = range.strip_prefix(&first_text).and_then(|tail| tail.strip_suffix(&last_text)) else {
            return Ok(range);
        };
        match (first.parts(), last.parts()) {
            ([("month", a), ("literal", _), ("day", _)], [("month", b), ("literal", _), ("day", day)]) if a == b => {
                Ok(format!("{first_text}{separator}{day}"))
            }
            ([("day", day), ("literal", literal), ("month", a)], [("day", _), ("literal", _), ("month", b)])
                if a == b =>
            {
                Ok(format!("{day}{}{separator}{last_text}", literal.trim_end()))
            }
            _ => Ok(range),
        }
    }

    pub(super) fn resolved<'js>(&self, ctx: &Ctx<'js>) -> Result<Object<'js>> {
        let calendar = self.locale.extensions.unicode.keywords.get(&icu_locale_core::extensions::unicode::key!("ca"));
        let numbering = self.locale.extensions.unicode.keywords.get(&icu_locale_core::extensions::unicode::key!("nu"));
        let out = object!(ctx; "locale" => self.locale.to_string(), "calendar" => calendar.map_or("gregory".to_owned(), ToString::to_string),
            "numberingSystem" => numbering.map_or("latn".to_owned(), ToString::to_string), "timeZone" => self.zone_name.as_str());
        for (key, value) in &self.resolved {
            out.set(*key, value.as_str())?;
        }
        if let Some(hour12) = self.hour12 {
            out.set("hour12", hour12)?;
            out.set("hourCycle", if hour12 { "h12" } else { "h23" })?;
        }
        Ok(out)
    }
}

fn date_part(part: writeable::Part) -> Option<&'static str> {
    (part.category == "datetime").then_some(part.value)
}

pub(super) fn display(formatted: &Formatted) -> String {
    formatted.string().replace('\u{202f}', " ")
}
