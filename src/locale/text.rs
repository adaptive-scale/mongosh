//! Locale negotiation, collation, list formatting, and text segmentation.

use fixed_decimal::{Decimal, SignedRoundingMode, UnsignedRoundingMode};
use icu_casemap::CaseMapper;
use icu_collator::{
    options::{AlternateHandling, CaseLevel, CollatorOptions, Strength},
    preferences::{CollationCaseFirst, CollationNumericOrdering},
    Collator, CollatorPreferences,
};
use icu_list::{
    options::{ListFormatterOptions, ListLength},
    ListFormatter,
};
use icu_locale::{LocaleCanonicalizer, LocaleExpander};
use icu_locale_core::Locale;
use icu_plurals::{PluralCategory, PluralRules};
use icu_segmenter::{GraphemeClusterSegmenter, SentenceSegmenter, WordSegmenter};
use rquickjs::{function::Rest, Array, Coerced, Ctx, Exception, Function, Object, Result, Value};
use writeable::Writeable;

use super::{default_locale, digits, option};
use crate::{js::object, shell_core::code_units};

pub(super) fn canonicalize(ctx: &Ctx<'_>, name: &str) -> Result<Locale> {
    let mut locale = name.parse().map_err(|_| Exception::throw_range(ctx, "Incorrect locale information provided"))?;
    LocaleCanonicalizer::new_extended().canonicalize(&mut locale);
    Ok(locale)
}

fn selected_locale(value: Value<'_>) -> Result<Locale> {
    let Some(text) = value.as_string() else { return Ok(default_locale()) };
    canonicalize(value.ctx(), &text.to_string()?)
}

pub(super) fn enum_option(
    options: &Value<'_>,
    service: &str,
    key: &str,
    values: &[&str],
    default: &str,
) -> Result<String> {
    let value = option(options, key)?;
    if value.is_undefined() {
        return Ok(default.to_owned());
    }
    let text = value.get::<Coerced<String>>()?.0;
    if values.contains(&text.as_str()) {
        Ok(text)
    } else {
        Err(Exception::throw_range(
            options.ctx(),
            &format!("Value {text} out of range for Intl.{service} options property {key}"),
        ))
    }
}

fn collator<'js>(ctx: Ctx<'js>, selected: Value<'js>, options: Value<'js>) -> Result<Object<'js>> {
    let locale = selected_locale(selected)?;
    let locale_name = locale.to_string();
    let mut prefs: CollatorPreferences = locale.into();
    let numeric = option(&options, "numeric")?;
    if !numeric.is_undefined() {
        prefs.numeric_ordering = Some(if numeric.get::<Coerced<bool>>()?.0 {
            CollationNumericOrdering::True
        } else {
            CollationNumericOrdering::False
        });
    }
    let case_first = enum_option(&options, "Collator", "caseFirst", &["upper", "lower", "false"], "")?;
    prefs.case_first = match case_first.as_str() {
        "upper" => Some(CollationCaseFirst::Upper),
        "lower" => Some(CollationCaseFirst::Lower),
        "false" => Some(CollationCaseFirst::False),
        _ => prefs.case_first,
    };
    let usage = enum_option(&options, "Collator", "usage", &["sort", "search"], "sort")?;
    let sensitivity =
        enum_option(&options, "Collator", "sensitivity", &["base", "accent", "case", "variant"], "variant")?;
    let mut settings = CollatorOptions::default();
    settings.strength = Some(match sensitivity.as_str() {
        "base" | "case" => Strength::Primary,
        "accent" => Strength::Secondary,
        _ => Strength::Tertiary,
    });
    if sensitivity == "case" {
        settings.case_level = Some(CaseLevel::On);
    }
    let ignore_punctuation = option(&options, "ignorePunctuation")?;
    if !ignore_punctuation.is_undefined() {
        settings.alternate_handling = Some(if ignore_punctuation.get::<Coerced<bool>>()?.0 {
            AlternateHandling::Shifted
        } else {
            AlternateHandling::NonIgnorable
        });
    }
    let collator =
        Collator::try_new(prefs, settings).map_err(|error| Exception::throw_range(&ctx, &error.to_string()))?;
    let resolved = collator.resolved_options();
    let compare = Function::new(ctx.clone(), move |ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>| {
        let a = code_units(crate::js::argument(&ctx, &args, 0).get::<Coerced<rquickjs::String>>()?.0)?;
        let b = code_units(crate::js::argument(&ctx, &args, 1).get::<Coerced<rquickjs::String>>()?.0)?;
        Ok::<i32, rquickjs::Error>(collator.compare_utf16(&a, &b) as i32)
    })?
    .with_name("")?
    .with_length(2)?;
    let case_first = match resolved.case_first {
        CollationCaseFirst::Upper => "upper",
        CollationCaseFirst::Lower => "lower",
        _ => "false",
    };
    let resolved = object!(&ctx; "locale" => locale_name, "usage" => usage, "sensitivity" => sensitivity,
        "ignorePunctuation" => resolved.alternate_handling == AlternateHandling::Shifted,
        "collation" => "default", "numeric" => resolved.numeric == CollationNumericOrdering::True, "caseFirst" => case_first);
    Ok(object!(&ctx; "compare" => compare, "resolved" => resolved))
}

fn list_formatter<'js>(ctx: Ctx<'js>, selected: Value<'js>, options: Value<'js>) -> Result<Object<'js>> {
    let locale = selected_locale(selected)?;
    let style = enum_option(&options, "ListFormat", "style", &["long", "short", "narrow"], "long")?;
    let kind = enum_option(&options, "ListFormat", "type", &["conjunction", "disjunction", "unit"], "conjunction")?;
    let length = match style.as_str() {
        "short" => ListLength::Short,
        "narrow" => ListLength::Narrow,
        _ => ListLength::Wide,
    };
    let settings = ListFormatterOptions::default().with_length(length);
    let prefs = locale.clone().into();
    let formatter = match kind.as_str() {
        "disjunction" => ListFormatter::try_new_or(prefs, settings),
        "unit" => ListFormatter::try_new_unit(prefs, settings),
        _ => ListFormatter::try_new_and(prefs, settings),
    }
    .map_err(|error| Exception::throw_range(&ctx, &error.to_string()))?;
    let format = Function::new(ctx.clone(), move |list: Array<'js>| {
        let values = list.iter::<String>().collect::<Result<Vec<_>>>()?;
        Ok::<_, rquickjs::Error>(formatter.format(values.iter()).write_to_string().into_owned())
    })?;
    let resolved = object!(&ctx; "locale" => locale.to_string(), "type" => kind, "style" => style);
    Ok(object!(&ctx; "format" => format, "resolved" => resolved))
}

fn category_name(category: PluralCategory) -> &'static str {
    match category {
        PluralCategory::Zero => "zero",
        PluralCategory::One => "one",
        PluralCategory::Two => "two",
        PluralCategory::Few => "few",
        PluralCategory::Many => "many",
        PluralCategory::Other => "other",
    }
}

fn plural_rules<'js>(ctx: Ctx<'js>, selected: Value<'js>, options: Value<'js>) -> Result<Object<'js>> {
    let locale = selected_locale(selected)?;
    let kind = enum_option(&options, "PluralRules", "type", &["cardinal", "ordinal"], "cardinal")?;
    let frac_min = digits(&options, "minimumFractionDigits", 0, 100)?;
    let frac_max = digits(&options, "maximumFractionDigits", 3.max(frac_min), 100)?;
    if frac_min > frac_max {
        return Err(Exception::throw_range(&ctx, "maximumFractionDigits value is out of range."));
    }
    let int_min = digits(&options, "minimumIntegerDigits", 1, 21)?.max(1);
    let prefs = locale.clone().into();
    let rules =
        if kind == "ordinal" { PluralRules::try_new_ordinal(prefs) } else { PluralRules::try_new_cardinal(prefs) }
            .map_err(|error| Exception::throw_range(&ctx, &error.to_string()))?;
    let categories = Array::new(ctx.clone())?;
    for (index, category) in rules.categories().enumerate() {
        categories.set(index, category_name(category))?;
    }
    let select = Function::new(ctx.clone(), move |Coerced(number): Coerced<f64>| {
        let Ok(mut decimal) = number.to_string().parse::<Decimal>() else { return "other" };
        decimal.round_with_mode(-frac_max, SignedRoundingMode::Unsigned(UnsignedRoundingMode::HalfExpand));
        decimal.trim_end();
        decimal.pad_end(-frac_min);
        category_name(rules.category_for(&decimal))
    })?;
    let resolved = object!(&ctx; "locale" => locale.to_string(), "type" => kind, "minimumIntegerDigits" => int_min,
        "minimumFractionDigits" => frac_min, "maximumFractionDigits" => frac_max, "pluralCategories" => categories);
    Ok(object!(&ctx; "select" => select, "resolved" => resolved))
}

fn boundaries<'js>(ctx: Ctx<'js>, text: rquickjs::String<'js>, granularity: String) -> Result<Array<'js>> {
    let units = code_units(text)?;
    let values = Array::new(ctx.clone())?;
    match granularity.as_str() {
        "word" => {
            let segmenter = WordSegmenter::new_auto(Default::default());
            let mut iterator = segmenter.segment_utf16(&units);
            let _ = iterator.next();
            for index in 0.. {
                let Some(end) = iterator.next() else { break };
                values.set(index, object!(&ctx; "end" => end, "word" => iterator.is_word_like()))?;
            }
        }
        "sentence" => {
            let segmenter = SentenceSegmenter::new(Default::default());
            for (index, end) in segmenter.segment_utf16(&units).skip(1).enumerate() {
                values.set(index, object!(&ctx; "end" => end))?;
            }
        }
        _ => {
            for (index, end) in GraphemeClusterSegmenter::new().segment_utf16(&units).skip(1).enumerate() {
                values.set(index, object!(&ctx; "end" => end))?;
            }
        }
    }
    Ok(values)
}

pub(super) fn register<'js>(ctx: &Ctx<'js>, intl: &Object<'js>) -> Result<()> {
    let native = Object::new(ctx.clone())?;
    native.set("defaultLocale", Function::new(ctx.clone(), || default_locale().to_string())?)?;
    native.set(
        "locale",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, name: String, transform: Option<String>| {
            let mut locale = canonicalize(&ctx, &name)?;
            let expander = LocaleExpander::new_extended();
            match transform.as_deref() {
                Some("maximize") => {
                    expander.maximize(&mut locale.id);
                }
                Some("minimize") => {
                    expander.minimize(&mut locale.id);
                }
                _ => {}
            }
            Ok::<_, rquickjs::Error>(object!(&ctx; "tag" => locale.to_string(), "baseName" => locale.id.to_string(),
            "language" => locale.id.language.to_string(), "script" => locale.id.script.map(|value| value.to_string()),
            "region" => locale.id.region.map(|value| value.to_string())))
        })?,
    )?;
    native.set("collator", Function::new(ctx.clone(), collator)?)?;
    native.set("listFormatter", Function::new(ctx.clone(), list_formatter)?)?;
    native.set("pluralRules", Function::new(ctx.clone(), plural_rules)?)?;
    native.set("boundaries", Function::new(ctx.clone(), boundaries)?)?;
    native.set(
        "caseMap",
        Function::new(ctx.clone(), |text: String, selected: Value<'js>, upper: bool| {
            let locale = selected_locale(selected)?;
            let mapper = CaseMapper::new();
            let mapped = if upper {
                mapper.uppercase_to_string(&text, &locale.id)
            } else {
                mapper.lowercase_to_string(&text, &locale.id)
            };
            Ok::<_, rquickjs::Error>(mapped.into_owned())
        })?,
    )?;
    let initialize: Function = ctx.eval(include_str!("text.js"))?;
    initialize.call((intl.clone(), native))
}
