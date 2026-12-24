//! The forms in which a script can write a sort.

use rquickjs::{Array, Atom, Coerced, Ctx, Object, Result, Value};

use crate::{
    errors,
    js::{call, define, json_string, Builtin},
};

fn sort_order<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> Result<Value<'js>> {
    let text = value.get::<Coerced<String>>()?.0.to_lowercase();
    if let Some(object) = value.as_object().filter(|_| !value.is_function()) {
        if object.contains_key("$meta")? {
            return Ok(value);
        }
    }
    let order = match text.as_str() {
        "ascending" | "asc" | "1" => 1,
        "descending" | "desc" | "-1" => -1,
        _ => return Err(errors::argument(ctx, format!("Invalid sort direction: {}", json_string(ctx, value)?))),
    };
    Ok(Value::new_int(ctx.clone(), order))
}

/// The sort as the server takes it: a document of names and directions.
pub(crate) fn sort_document<'js>(sort: Value<'js>) -> Result<Value<'js>> {
    let ctx = sort.ctx().clone();
    if sort.is_undefined() || sort.is_null() {
        return Ok(Value::new_undefined(ctx));
    }
    let single = |key: &Value<'js>, direction: Value<'js>| -> Result<Vec<(Atom<'js>, Value<'js>)>> {
        Ok(vec![(Atom::from_value(ctx.clone(), key)?, direction)])
    };
    let ascending = || Value::new_int(ctx.clone(), 1);
    let fields = if sort.is_string() {
        single(&sort, ascending())?
    } else if let Some(array) = sort.as_array() {
        let first: Value = array.get(0)?;
        let second: Value = array.get(1)?;
        if first.is_array() {
            sort_pairs(array)?
        } else if array.len() == 2 && is_direction(&second)? {
            single(&first, second)?
        } else {
            array
                .iter::<Value>()
                .map(|key| Ok((Atom::from_value(ctx.clone(), &key?)?, ascending())))
                .collect::<Result<_>>()?
        }
    } else if let Some(object) = sort.as_object().filter(|_| !sort.is_function()) {
        if object.is_instance_of(Builtin::Map.get::<Object>(&ctx)?) {
            let entries: Value = call(object, "entries", ())?;
            sort_pairs(&call(&Builtin::Array.get(&ctx)?, "from", (entries,))?)?
        } else {
            object.props::<Atom, Value>().collect::<Result<_>>()?
        }
    } else {
        return Err(errors::argument(
            &ctx,
            format!("Invalid sort format: {} Sort must be a valid object", json_string(&ctx, sort)?),
        ));
    };
    if fields.is_empty() {
        return Ok(Value::new_undefined(ctx));
    }
    let out = Object::new(ctx.clone())?;
    for (key, direction) in fields {
        let order = sort_order(&ctx, direction)?;
        define(&out, key, order)?;
    }
    Ok(out.into_value())
}

/// The fields of a sort that is written as pairs of a name and a direction.
fn sort_pairs<'js>(pairs: &Array<'js>) -> Result<Vec<(Atom<'js>, Value<'js>)>> {
    let pair = |pair: Result<Array<'js>>| {
        let pair = pair?;
        Ok((Atom::from_value(pair.ctx().clone(), &pair.get(0)?)?, pair.get(1)?))
    };
    pairs.iter::<Array>().map(pair).collect()
}

/// Whether the second item of a list is the direction of the first one.
fn is_direction(value: &Value<'_>) -> Result<bool> {
    if value.is_object() || value.is_null() {
        return Ok(false);
    }
    let text = value.get::<Coerced<String>>()?.0.to_lowercase();
    Ok(matches!(text.as_str(), "1" | "-1" | "asc" | "desc" | "ascending" | "descending"))
}
