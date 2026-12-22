//! ECMA-402 number formatting options and decimal rendering.

use fixed_decimal::{Decimal, SignDisplay, SignedRoundingMode, UnsignedRoundingMode};
use icu_decimal::{options::GroupingStrategy, CompactDecimalFormatter, DecimalFormatter};
use icu_experimental::dimension::currency::{formatter::CurrencyFormatter, options::CurrencyUsage, CurrencyType};
use icu_locale_core::Locale;
use rquickjs::{Coerced, Ctx, Exception, Function, Object, Result, Value};

use super::{digits, option, parts::Formatted, text::enum_option};
use crate::js::object;

struct Settings {
    style: String,
    currency: Option<String>,
    currency_display: String,
    currency_sign: String,
    unit: Option<String>,
    unit_display: String,
    int_min: i16,
    frac_min: i16,
    frac_max: i16,
    significant: Option<(i16, i16)>,
    grouping: &'static str,
    notation: String,
    compact_display: String,
    sign: String,
    rounding: String,
    trailing_zero: String,
}

impl Settings {
    fn new(options: &Value<'_>) -> Result<Self> {
        let ctx = options.ctx();
        let style = enum_option(options, "style", &["decimal", "percent", "currency", "unit"], "decimal")?;
        let currency = if style == "currency" {
            let code = option(options, "currency")?;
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
        let unit = if style == "unit" {
            let unit = option(options, "unit")?;
            if unit.is_undefined() {
                return Err(Exception::throw_type(ctx, "Unit is required with unit style"));
            }
            let name = unit.get::<Coerced<String>>()?.0;
            if !UNITS.contains(&name.as_str())
                && !name.split_once("-per-").is_some_and(|(a, b)| UNITS.contains(&a) && UNITS.contains(&b))
            {
                return Err(Exception::throw_range(ctx, &format!("Invalid unit argument: {name}")));
            }
            Some(name)
        } else {
            None
        };
        let currency_digits = match currency.as_deref() {
            Some(
                "BIF" | "CLP" | "DJF" | "GNF" | "ISK" | "JPY" | "KMF" | "KRW" | "PYG" | "RWF" | "UGX" | "UYI" | "VND"
                | "VUV" | "XAF" | "XOF" | "XPF",
            ) => 0,
            Some("BHD" | "IQD" | "JOD" | "KWD" | "LYD" | "OMR" | "TND") => 3,
            Some("CLF" | "UYW") => 4,
            Some(_) => 2,
            None => 0,
        };
        let default_max = if matches!(style.as_str(), "decimal" | "unit") { 3 } else { currency_digits };
        let specified_max = digits(options, "maximumFractionDigits", -1, 100)?;
        let default_min = if specified_max < 0 { currency_digits } else { currency_digits.min(specified_max) };
        let frac_min = digits(options, "minimumFractionDigits", default_min, 100)?;
        let frac_max = if specified_max < 0 { default_max.max(frac_min) } else { specified_max };
        if frac_min > frac_max {
            return Err(Exception::throw_range(ctx, "maximumFractionDigits value is out of range"));
        }
        let significant = {
            let min = digits(options, "minimumSignificantDigits", 0, 21)?;
            let max = digits(options, "maximumSignificantDigits", 0, 21)?;
            if min == 0 && max == 0 {
                None
            } else {
                let (min, max) = (min.max(1), if max == 0 { 21 } else { max });
                if min > max {
                    return Err(Exception::throw_range(ctx, "maximumSignificantDigits value is out of range"));
                }
                Some((min, max))
            }
        };
        let notation =
            enum_option(options, "notation", &["standard", "compact", "engineering", "scientific"], "standard")?;
        let grouping = option(options, "useGrouping")?;
        let grouping = match (grouping.as_bool(), grouping.as_string()) {
            (Some(false), _) => "never",
            (Some(true), _) => "always",
            (_, Some(text)) if text.to_string()? == "min2" => "min2",
            (_, Some(text)) if text.to_string()? == "always" => "always",
            _ if notation == "compact" => "min2",
            _ => "auto",
        };
        Ok(Self {
            style,
            currency,
            unit,
            int_min: digits(options, "minimumIntegerDigits", 1, 21)?.max(1),
            frac_min,
            frac_max,
            significant,
            grouping,
            notation,
            sign: enum_option(options, "signDisplay", &["auto", "always", "never", "negative", "exceptZero"], "auto")?,
            rounding: enum_option(
                options,
                "roundingMode",
                &["ceil", "floor", "expand", "trunc", "halfCeil", "halfFloor", "halfExpand", "halfTrunc", "halfEven"],
                "halfExpand",
            )?,
            trailing_zero: enum_option(options, "trailingZeroDisplay", &["auto", "stripIfInteger"], "auto")?,
            currency_display: enum_option(
                options,
                "currencyDisplay",
                &["code", "symbol", "narrowSymbol", "name"],
                "symbol",
            )?,
            currency_sign: enum_option(options, "currencySign", &["standard", "accounting"], "standard")?,
            unit_display: enum_option(options, "unitDisplay", &["short", "narrow", "long"], "short")?,
            compact_display: enum_option(options, "compactDisplay", &["short", "long"], "short")?,
        })
    }

    fn sign_display(&self) -> SignDisplay {
        match self.sign.as_str() {
            "always" => SignDisplay::Always,
            "exceptZero" => SignDisplay::ExceptZero,
            "never" => SignDisplay::Never,
            "negative" => SignDisplay::Negative,
            _ => SignDisplay::Auto,
        }
    }

    fn rounded(&self, decimal: &mut Decimal) {
        use SignedRoundingMode as S;
        use UnsignedRoundingMode as U;
        let mode = match self.rounding.as_str() {
            "ceil" => S::Ceil,
            "floor" => S::Floor,
            "halfCeil" => S::HalfCeil,
            "halfFloor" => S::HalfFloor,
            "expand" => S::Unsigned(U::Expand),
            "trunc" => S::Unsigned(U::Trunc),
            "halfTrunc" => S::Unsigned(U::HalfTrunc),
            "halfEven" => S::Unsigned(U::HalfEven),
            _ => S::Unsigned(U::HalfExpand),
        };
        let maximum = self.significant.map_or(-self.frac_max, |(_, max)| decimal.nonzero_magnitude_start() + 1 - max);
        decimal.round_with_mode(maximum, mode);
        decimal.trim_end();
        let minimum = self.significant.map_or(-self.frac_min, |(min, _)| decimal.nonzero_magnitude_start() + 1 - min);
        if self.trailing_zero != "stripIfInteger" || decimal.nonzero_magnitude_end() < 0 {
            decimal.pad_end(minimum);
        }
        decimal.pad_start(self.int_min);
        decimal.apply_sign_display(self.sign_display());
    }

    fn resolved<'js>(&self, ctx: &Ctx<'js>, locale: &Locale) -> Result<Object<'js>> {
        let numbering = locale.extensions.unicode.keywords.get(&icu_locale_core::extensions::unicode::key!("nu"));
        let out = object!(ctx; "locale" => locale.to_string(), "numberingSystem" => numbering.map_or("latn".to_owned(), ToString::to_string),
            "style" => self.style.as_str());
        if let Some(code) = &self.currency {
            out.set("currency", code.as_str())?;
            out.set("currencyDisplay", self.currency_display.as_str())?;
            out.set("currencySign", self.currency_sign.as_str())?;
        }
        if let Some(unit) = &self.unit {
            out.set("unit", unit.as_str())?;
            out.set("unitDisplay", self.unit_display.as_str())?;
        }
        out.set("minimumIntegerDigits", self.int_min)?;
        if let Some((min, max)) = self.significant {
            out.set("minimumSignificantDigits", min)?;
            out.set("maximumSignificantDigits", max)?;
        } else {
            out.set("minimumFractionDigits", self.frac_min)?;
            out.set("maximumFractionDigits", self.frac_max)?;
        }
        if self.grouping == "never" {
            out.set("useGrouping", false)?;
        } else {
            out.set("useGrouping", self.grouping)?;
        }
        out.set("notation", self.notation.as_str())?;
        if self.notation == "compact" {
            out.set("compactDisplay", self.compact_display.as_str())?;
        }
        out.set("signDisplay", self.sign.as_str())?;
        out.set("roundingIncrement", 1)?;
        out.set("roundingMode", self.rounding.as_str())?;
        out.set("roundingPriority", if self.notation == "compact" { "morePrecision" } else { "auto" })?;
        out.set("trailingZeroDisplay", self.trailing_zero.as_str())?;
        Ok(out)
    }
}

pub(super) fn formatter<'js>(ctx: Ctx<'js>, selected: String, options: Value<'js>) -> Result<Object<'js>> {
    let locale = super::text::canonicalize(&ctx, &selected)?;
    let settings = Settings::new(&options)?;
    let resolved = settings.resolved(&ctx, &locale)?;
    let format = Function::new(ctx.clone(), move |value: Value<'js>, parts: bool| {
        let ctx = value.ctx().clone();
        let formatted = format(value, &locale, &settings)?;
        if parts {
            Ok::<_, rquickjs::Error>(formatted.array(&ctx)?.into_value())
        } else {
            Ok(rquickjs::String::from_str(ctx, &formatted.string())?.into_value())
        }
    })?;
    Ok(object!(&ctx; "resolved" => resolved, "format" => format))
}

pub(super) fn number_part(part: writeable::Part) -> Option<&'static str> {
    use icu_decimal::parts::*;
    match part {
        PLUS_SIGN => Some("plusSign"),
        MINUS_SIGN => Some("minusSign"),
        INTEGER => Some("integer"),
        FRACTION => Some("fraction"),
        GROUP => Some("group"),
        DECIMAL => Some("decimal"),
        _ if part.category == "currency" => Some("currency"),
        _ if part.value == "compact" => Some("compact"),
        _ => None,
    }
}

fn format(value: Value<'_>, locale: &Locale, settings: &Settings) -> Result<Formatted> {
    let ctx = value.ctx();
    let number = if value.is_big_int() { None } else { Some(value.get::<Coerced<f64>>()?.0) };
    let mut formatted = Formatted::default();
    let Some(text) = number.map_or_else(
        || value.get::<Coerced<String>>().map(|text| Some(text.0)),
        |number| Ok(number.is_finite().then(|| number.to_string())),
    )?
    else {
        let number = number.expect("nonfinite numeric value");
        if settings.sign != "never" {
            if number.is_sign_negative() && !number.is_nan() {
                formatted.push("minusSign", "-");
            } else if settings.sign == "always" || settings.sign == "exceptZero" && !number.is_nan() {
                formatted.push("plusSign", "+");
            }
        }
        if number.is_nan() {
            formatted.push("nan", "NaN");
        } else {
            formatted.push("infinity", "∞");
        }
        return Ok(formatted);
    };
    let mut decimal: Decimal = text.parse().map_err(|_| Exception::throw_range(ctx, "Number is out of range"))?;
    if settings.style == "percent" {
        decimal.multiply_pow10(2);
    }
    let failure = |error: String| Exception::throw_range(ctx, &error);
    if settings.notation == "compact" && settings.currency.is_none() && settings.unit.is_none() {
        let compact = if settings.compact_display == "long" {
            CompactDecimalFormatter::try_new_long(locale.clone().into(), Default::default())
        } else {
            CompactDecimalFormatter::try_new_short(locale.clone().into(), Default::default())
        }
        .map_err(|error| failure(error.to_string()))?;
        decimal.apply_sign_display(settings.sign_display());
        formatted = Formatted::write(compact.format(&decimal), number_part);
    } else {
        let scientific = matches!(settings.notation.as_str(), "scientific" | "engineering");
        let mut exponent = decimal.nonzero_magnitude_start();
        if settings.notation == "engineering" {
            exponent -= exponent.rem_euclid(3);
        }
        if scientific {
            decimal.multiply_pow10(-exponent);
        }
        settings.rounded(&mut decimal);
        if scientific && decimal.nonzero_magnitude_start() >= if settings.notation == "engineering" { 3 } else { 1 } {
            let adjustment = decimal.nonzero_magnitude_start();
            exponent += adjustment;
            decimal.multiply_pow10(-adjustment);
            settings.rounded(&mut decimal);
        }
        let grouping = if scientific {
            GroupingStrategy::Never
        } else {
            match settings.grouping {
                "never" => GroupingStrategy::Never,
                "min2" => GroupingStrategy::Min2,
                "always" => GroupingStrategy::Always,
                _ => GroupingStrategy::Auto,
            }
        };
        if let Some(code) = &settings.currency {
            let currency = CurrencyType::try_from_str(code).map_err(|error| failure(error.to_string()))?;
            let prefs = locale.clone().into();
            let usage = if settings.currency_sign == "accounting" {
                CurrencyUsage::Accounting
            } else {
                CurrencyUsage::Standard
            };
            let formatter = match settings.currency_display.as_str() {
                "code" => CurrencyFormatter::try_new_code(prefs, currency, usage.into()),
                "name" => CurrencyFormatter::try_new_name(prefs, currency),
                "narrowSymbol" => CurrencyFormatter::try_new_symbol_narrow(prefs, currency, usage.into()),
                _ => CurrencyFormatter::try_new_symbol(prefs, currency, usage.into()),
            }
            .map_err(|error| failure(error.to_string()))?;
            formatted = Formatted::write(formatter.format_fixed_decimal(&decimal), number_part);
        } else {
            let formatter = DecimalFormatter::try_new(locale.clone().into(), grouping.into())
                .map_err(|error| failure(error.to_string()))?;
            formatted = Formatted::write(formatter.format(&decimal), number_part);
        }
        if scientific {
            formatted.push("exponentSeparator", "E");
            if exponent < 0 {
                formatted.push("exponentMinusSign", "-");
            }
            formatted.push("exponentInteger", &exponent.unsigned_abs().to_string());
        }
    }
    if settings.style == "percent" {
        if matches!(locale.id.language.as_str(), "de" | "fr") {
            formatted.push("literal", "\u{a0}");
        }
        formatted.push("percentSign", "%");
    } else if let Some(unit) = &settings.unit {
        let label = unit_label(unit, &settings.unit_display, &decimal);
        if settings.unit_display != "narrow" {
            formatted.push("literal", " ");
        }
        formatted.push("unit", &label);
    }
    Ok(formatted)
}

pub(super) const UNITS: &[&str] = &[
    "acre",
    "bit",
    "byte",
    "celsius",
    "centimeter",
    "day",
    "degree",
    "fahrenheit",
    "fluid-ounce",
    "foot",
    "gallon",
    "gigabit",
    "gigabyte",
    "gram",
    "hectare",
    "hour",
    "inch",
    "kilobit",
    "kilobyte",
    "kilogram",
    "kilometer",
    "liter",
    "megabit",
    "megabyte",
    "meter",
    "microsecond",
    "mile",
    "mile-scandinavian",
    "milliliter",
    "millimeter",
    "millisecond",
    "minute",
    "month",
    "nanosecond",
    "ounce",
    "percent",
    "petabyte",
    "pound",
    "second",
    "stone",
    "terabit",
    "terabyte",
    "week",
    "yard",
    "year",
];

fn unit_label(unit: &str, width: &str, value: &Decimal) -> String {
    fn short(unit: &str) -> &str {
        match unit {
            "centimeter" => "cm",
            "meter" => "m",
            "millimeter" => "mm",
            "kilometer" => "km",
            "inch" => "in",
            "foot" => "ft",
            "mile" => "mi",
            "yard" => "yd",
            "gram" => "g",
            "kilogram" => "kg",
            "ounce" => "oz",
            "pound" => "lb",
            "liter" => "L",
            "milliliter" => "mL",
            "hour" => "h",
            "minute" => "min",
            "second" => "sec",
            "millisecond" => "ms",
            "microsecond" => "μs",
            "nanosecond" => "ns",
            "degree" => "°",
            "celsius" => "°C",
            "fahrenheit" => "°F",
            "percent" => "%",
            "byte" => "B",
            "kilobyte" => "kB",
            "megabyte" => "MB",
            "gigabyte" => "GB",
            "terabyte" => "TB",
            "petabyte" => "PB",
            _ => unit,
        }
    }
    fn long(unit: &str, singular: bool) -> String {
        if singular || unit == "percent" {
            return unit.replace('-', " ");
        }
        match unit {
            "foot" => "feet".into(),
            "inch" => "inches".into(),
            _ => format!("{}s", unit.replace('-', " ")),
        }
    }
    let singular = value.nonzero_magnitude_start() == 0 && value.nonzero_magnitude_end() == 0 && value.digit_at(0) == 1;
    match (width, unit.split_once("-per-")) {
        ("long", Some((a, b))) => format!("{} per {}", long(a, singular), long(b, true)),
        ("long", None) => long(unit, singular),
        (_, Some((a, b))) => format!("{}/{}", short(a), short(b)),
        (_, None) => short(unit).into(),
    }
}
