//! Render console.table rows using the shell inspector for individual cells.

use std::{
    collections::{HashMap, HashSet},
    fmt::Write,
};

use rquickjs::{function::Rest, Array, Coerced, Constructor, Ctx, Function, Object, Result, Value};
use unicode_width::UnicodeWidthStr;

use super::{argument, call, inspect, print_formatted, print_options};
use crate::js::{instance_of, typeof_name, Builtin, Intrinsics};

type Row<'js> = (String, HashMap<String, Value<'js>>);

pub(super) fn console_table<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<()> {
    let data = argument(&ctx, &args, 0);
    let properties = argument(&ctx, &args, 1);
    let opts = print_options(&ctx, false)?;
    let explicit = if properties.is_undefined() {
        None
    } else if let Some(properties) = properties.as_array() {
        Some(properties.iter::<Coerced<String>>().map(|value| value.map(|name| name.0)).collect::<Result<Vec<_>>>()?)
    } else {
        return Err(invalid_properties(&ctx, properties, &opts)?);
    };
    let Some(object) = data.as_object().filter(|_| !data.is_function()) else {
        return print_formatted(&ctx, vec![data], opts);
    };

    crate::process::write_text(&format_table(&ctx, object, explicit, opts)?, false);
    Ok(())
}

/// The text that `console.table()` prints for a list of documents.
pub(crate) fn render<'js>(ctx: &Ctx<'js>, list: &Object<'js>) -> Result<String> {
    format_table(ctx, list, None, print_options(ctx, false)?)
}

fn format_table<'js>(
    ctx: &Ctx<'js>,
    object: &Object<'js>,
    explicit: Option<Vec<String>>,
    opts: Object<'js>,
) -> Result<String> {
    let (index, columns, rows) = if let Some((columns, rows)) = collection_rows(ctx, object)? {
        ("(iteration index)", columns, rows)
    } else {
        let (columns, rows) = record_rows(ctx, object, explicit)?;
        ("(index)", columns, rows)
    };

    opts.set("depth", 0)?;
    opts.set("compact", true)?;
    opts.set("breakLength", f64::INFINITY)?;
    opts.set("maxArrayLength", 3)?;
    opts.set("colors", false)?;
    let body = rows
        .into_iter()
        .map(|(index, mut values)| {
            let mut cells = vec![index];
            for column in &columns {
                let cell = values.remove(column).map(|value| inspect(ctx, value, opts.clone())).transpose()?;
                cells.push(cell.unwrap_or_default());
            }
            Ok(cells)
        })
        .collect::<Result<Vec<_>>>()?;
    let header = std::iter::once(index.to_owned()).chain(columns).collect();
    Ok(render_table(header, body))
}

fn invalid_properties<'js>(ctx: &Ctx<'js>, value: Value<'js>, opts: &Object<'js>) -> Result<rquickjs::Error> {
    let actual = if value.is_null() {
        "null".to_owned()
    } else if value.is_object() && !value.is_function() {
        let name = value
            .as_object()
            .and_then(|object| object.get::<_, Object>("constructor").ok())
            .and_then(|constructor| constructor.get::<_, String>("name").ok());
        match name {
            Some(name) => format!("an instance of {name}"),
            None => "an object".to_owned(),
        }
    } else {
        let kind = typeof_name(&value);
        format!("type {kind} ({})", inspect(ctx, value, opts.clone())?)
    };
    let constructor: Constructor = Builtin::TypeError.get(ctx)?;
    let error: Object = constructor
        .construct((format!("The \"properties\" argument must be an instance of Array. Received {actual}"),))?;
    error.set("code", "ERR_INVALID_ARG_TYPE")?;
    Ok(ctx.throw(error.into_value()))
}

fn record_rows<'js>(
    ctx: &Ctx<'js>,
    object: &Object<'js>,
    explicit: Option<Vec<String>>,
) -> Result<(Vec<String>, Vec<Row<'js>>)> {
    let has_own: Function = Builtin::Object.get::<Object>(ctx)?.get("hasOwn")?;
    let mut columns = Vec::new();
    let mut seen = HashSet::new();
    let mut rows = Vec::new();
    let mut has_scalars = false;
    for property in object.props::<String, Value>() {
        let (index, value) = property?;
        let mut values = HashMap::new();
        if let Some(row) = value.as_object() {
            if let Some(explicit) = &explicit {
                for key in explicit {
                    if !values.contains_key(key) && has_own.call::<_, bool>((row.clone(), key.as_str()))? {
                        values.insert(key.clone(), row.get(key.as_str())?);
                    }
                }
            } else {
                for property in row.props::<String, Value>() {
                    let (key, value) = property?;
                    if seen.insert(key.clone()) {
                        columns.push(key.clone());
                    }
                    values.insert(key, value);
                }
            }
        } else if explicit.is_none() {
            values.insert("Values".to_owned(), value);
            has_scalars = true;
        }
        rows.push((index, values));
    }
    if let Some(explicit) = explicit {
        for key in explicit {
            if seen.insert(key.clone()) {
                columns.push(key);
            }
        }
    } else if has_scalars && seen.insert("Values".to_owned()) {
        columns.push("Values".to_owned());
    }
    // JavaScript enumerates canonical integer property keys first.
    columns.sort_by_key(|name| name.parse::<u32>().ok().filter(|n| n.to_string() == *name).unwrap_or(u32::MAX));
    Ok((columns, rows))
}

fn collection_rows<'js>(ctx: &Ctx<'js>, object: &Object<'js>) -> Result<Option<(Vec<String>, Vec<Row<'js>>)>> {
    let intrinsics = Intrinsics::get(ctx);
    let is_map = instance_of(object, &Builtin::Map.get(ctx)?)?;
    let set = Builtin::Set.get::<Object>(ctx)?;
    if !is_map && !instance_of(object, &set)? {
        return Ok(None);
    }
    let entries: Array = if is_map {
        intrinsics.map_entries.call((object.clone(),))?
    } else {
        let array: Object = Builtin::Array.get(ctx)?;
        call(&array, "from", (object.clone(),))?
    };
    let mut rows = Vec::new();
    for (index, entry) in entries.iter::<Value>().enumerate() {
        let entry = entry?;
        let values = if is_map {
            let pair: Array = entry.get()?;
            HashMap::from([("Key".to_owned(), pair.get(0)?), ("Values".to_owned(), pair.get(1)?)])
        } else {
            HashMap::from([("Values".to_owned(), entry)])
        };
        rows.push((index.to_string(), values));
    }
    let columns = if is_map { vec!["Key".to_owned(), "Values".to_owned()] } else { vec!["Values".to_owned()] };
    Ok(Some((columns, rows)))
}

fn render_table(header: Vec<String>, rows: Vec<Vec<String>>) -> String {
    let mut widths = vec![0; header.len()];
    let measured: Vec<Vec<_>> = std::iter::once(header)
        .chain(rows)
        .map(|row| {
            row.into_iter()
                .zip(&mut widths)
                .map(|(cell, maximum)| {
                    let width = UnicodeWidthStr::width(crate::inspect::remove_colors(&cell).as_ref());
                    *maximum = (*maximum).max(width);
                    (cell, width)
                })
                .collect()
        })
        .collect();

    let border = |left, joint, right| {
        let line = widths.iter().map(|width| "─".repeat(width + 2)).collect::<Vec<_>>().join(joint);
        format!("{left}{line}{right}\n")
    };
    let mut output = border('┌', "┬", '┐');
    for (index, row) in measured.into_iter().enumerate() {
        for ((cell, width), maximum) in row.into_iter().zip(&widths) {
            let _ = write!(output, "│ {cell}{}", " ".repeat(maximum - width + 1));
        }
        output.push_str("│\n");
        if index == 0 {
            output.push_str(&border('├', "┼", '┤'));
        }
    }
    output.push_str(&border('└', "┴", '┘'));
    output
}
