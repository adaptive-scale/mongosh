//! Tab completion.

use std::{
    collections::BTreeSet,
    time::{Duration, Instant},
};

use rquickjs::{object::Filter, Ctx, Function, IntoJs, Object, Result, Value};

use super::commands::{require_mongo, DIRECT_COMMANDS};
use crate::{
    active::{Active, Helper, NameCache},
    handles::{child_collection, Database},
    js::{
        call, if_ok,
        properties::{passive_property, proxy_target, PrototypeChain},
        state, Builtin, Intrinsics,
    },
    pattern::regex,
};

mod arguments;

/// How long completion reuses the names it read from the server.
const NAME_LIFETIME: Duration = Duration::from_secs(5);

const SHOW_TOPICS: &[&str] =
    &["databases", "dbs", "collections", "tables", "profile", "users", "roles", "log", "logs", "startupWarnings"];
const KEYWORDS: &[&str] = &[
    "async",
    "await",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "debugger",
    "default",
    "delete",
    "do",
    "else",
    "false",
    "finally",
    "for",
    "function",
    "if",
    "in",
    "instanceof",
    "let",
    "new",
    "null",
    "return",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "typeof",
    "undefined",
    "var",
    "void",
    "while",
    "yield",
];

fn identifier(text: &str) -> bool {
    regex!(r"^[A-Za-z_$][A-Za-z0-9_$]*$").is_match(text)
}

fn collection_names(db: &Database<'_>) -> Vec<String> {
    let ctx = db.ctx();
    let client = db.mongo().client();
    if let Some(cache) = &*state::<Active>(ctx).collection_names.borrow() {
        if cache.owner == **db && cache.client == Some(client) && cache.at.elapsed() <= NAME_LIFETIME {
            return cache.names.clone();
        }
    }
    let at = Instant::now();
    let Some(names) = if_ok(ctx, call::<Vec<String>>(db, "getCollectionNames", ())) else {
        return Vec::new();
    };
    let cache = NameCache { owner: (**db).clone(), client: Some(client), names: names.clone(), at };
    state::<Active>(ctx).collection_names.replace(Some(cache));
    names
}

fn property_names(object: Object<'_>) -> Result<BTreeSet<String>> {
    let object_proto = Intrinsics::get(object.ctx()).object_prototype.clone();
    let mut names = BTreeSet::new();
    for current in PrototypeChain::passive(object) {
        let current = current?;
        for key in current.own_keys::<String>(Filter::new().string()) {
            let key = key?;
            if !key.starts_with('_') && identifier(&key) {
                names.insert(key);
            }
        }
        if current == object_proto {
            break;
        }
    }
    Ok(names)
}

/// The position of the parenthesis that opens the call at the end of this text.
fn call_start(text: &str) -> Option<usize> {
    let mut depth = 0;
    text.char_indices().rev().find_map(|(index, ch)| {
        match ch {
            ')' => depth += 1,
            '(' => depth -= 1,
            _ => {}
        }
        (ch == '(' && depth == 0).then_some(index)
    })
}

/// What the call at the end of this text returns, going by the documented methods.
fn after_call<'js>(ctx: &Ctx<'js>, text: &str) -> Result<Option<Object<'js>>> {
    let Some(start) = call_start(text) else { return Ok(None) };
    let Some(member) = regex!(r"([A-Za-z_$][A-Za-z0-9_$]*)$").find(&text[..start]) else { return Ok(None) };
    let Some(receiver) = text[..member.start()].trim_end().strip_suffix('.') else { return Ok(None) };
    let receiver = receiver.trim_end();
    let object = if receiver.ends_with(')') {
        after_call(ctx, receiver)?
    } else {
        match regex!(r"[A-Za-z_$][A-Za-z0-9_$]*(?:\.[A-Za-z_$][A-Za-z0-9_$]*)*$").find(receiver) {
            Some(chain) => member_target(ctx, chain.as_str())?,
            None => None,
        }
    };
    let Some(object) = object else { return Ok(None) };
    let Some(prototype) = crate::help::completion_result(&object, member.as_str())? else { return Ok(None) };
    let args = &text[start + 1..text.len() - 1];
    match arguments::sibling_database(&object, member.as_str(), args)? {
        Some(database) => database.into_js(ctx).map(Value::into_object),
        None => Ok(Some(prototype)),
    }
}

/// The object whose properties a value offers, looking through proxies.
fn boxed(value: Value<'_>) -> Result<Option<Object<'_>>> {
    let Some(value) = proxy_target(value).filter(|value| !value.is_null() && !value.is_undefined()) else {
        return Ok(None);
    };
    let object: Function = Builtin::Object.get(value.ctx())?;
    object.call((value,)).map(Some)
}

/// Evaluate a chain of names. Pressing Tab must not run user code, so a
/// getter or a proxy trap ends the lookup.
fn member_target<'js>(ctx: &Ctx<'js>, chain: &str) -> Result<Option<Object<'js>>> {
    let mut pieces = chain.split('.');
    let root = pieces.next().unwrap_or_default();
    let mut target: Value = match (root, passive_property(ctx.globals(), root)?) {
        ("db", _) => crate::active::database(ctx).into_js(ctx)?,
        // The shell defines the helpers as accessors until a script assigns them.
        (name, Some(property)) => match Helper::named(name).filter(|_| property.getter.is_some()) {
            Some(helper) => crate::active::helper(ctx, helper).into_js(ctx)?,
            None => property.value,
        },
        (_, None) => return Ok(None),
    };
    for piece in pieces {
        let Some(object) = boxed(target)? else { return Ok(None) };
        target = match passive_property(object.clone(), piece)? {
            Some(property) => property.value,
            None => match child_collection(&object, piece)? {
                Some(collection) => collection.into_js(ctx)?,
                None => return Ok(None),
            },
        };
    }
    boxed(target)
}

/// The candidates that start with the last part of a line, and where that part starts.
type Completion = (usize, Vec<String>);

fn matching(line: &str, partial: &str, names: impl IntoIterator<Item = impl Into<String>>) -> Completion {
    let names = names.into_iter().map(Into::into).filter(|name: &String| name.starts_with(partial));
    (line.len() - partial.len(), names.collect())
}

pub(crate) fn complete(ctx: &Ctx<'_>, line: &str) -> Result<Completion> {
    if let Some(entry) = regex!(r"^\s*use\s+(\S*)$").captures(line) {
        let names = require_mongo(ctx.clone()).and_then(|mongo| call::<Vec<String>>(&mongo, "getDBNames", ()));
        let mut names = if_ok(ctx, names).unwrap_or_default();
        names.sort();
        return Ok(matching(line, &entry[1], names));
    }
    if let Some(entry) = regex!(r"^\s*show\s+(\S*)$").captures(line) {
        return Ok(matching(line, &entry[1], SHOW_TOPICS.iter().copied()));
    }
    if let Some(entry) = regex!(r"^\s*snippet\s+((?:\S+\s+)*)(\S*)$").captures(line) {
        let words: Vec<&str> =
            entry[1].split_whitespace().chain([entry.get(2).map_or("", |word| word.as_str())]).collect();
        return Ok((line.len() - entry[2].len(), crate::snippets::complete(ctx, &words)));
    }
    let member = regex!(r"(?:([A-Za-z_$][A-Za-z0-9_$]*(?:\.[A-Za-z_$][A-Za-z0-9_$]*)*)|(\)))?\.([A-Za-z0-9_$]*)$");
    if let Some(entry) = member.captures(line) {
        let target = match (entry.get(1), entry.get(2)) {
            (Some(chain), _) => member_target(ctx, chain.as_str()),
            (None, Some(paren)) => after_call(ctx, &line[..paren.end()]),
            (None, None) => Ok(None),
        };
        let Some(target) = if_ok(ctx, target).flatten() else { return Ok((line.len(), Vec::new())) };
        return Ok(matching(line, &entry[3], members(target)?));
    }
    match regex!(r"([A-Za-z_$][A-Za-z0-9_$]*)$").find(line) {
        Some(partial) => match arguments::arguments(ctx, line, partial.start()) {
            Some(names) => Ok((partial.start(), names)),
            None => Ok(matching(line, partial.as_str(), words(ctx, line[..partial.start()].trim().is_empty())?)),
        },
        None => Ok((line.len(), Vec::new())),
    }
}

/// The properties of an object, and the collections of a database.
fn members(target: Object<'_>) -> Result<BTreeSet<String>> {
    let mut names = property_names(target.clone())?;
    if let Some(db) = Database::find(target.into_value()) {
        names.extend(collection_names(&db).into_iter().filter(|name| identifier(name)));
    }
    Ok(names)
}

/// The globals and keywords, and at the start of a line the commands.
fn words(ctx: &Ctx<'_>, first: bool) -> Result<BTreeSet<String>> {
    let mut names = ctx.globals().own_keys::<String>(Filter::new().string()).collect::<Result<BTreeSet<_>>>()?;
    names.extend(KEYWORDS.iter().map(|word| (*word).to_owned()));
    if first {
        names.extend(DIRECT_COMMANDS.iter().map(|name| (*name).to_owned()));
    }
    names.retain(|name| !name.starts_with("__") && identifier(name));
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{classes::ShellClass, engine::Engine, handles::Mongo};

    #[test]
    fn completion_uses_receiver_identity_and_registered_methods() {
        let engine = Engine::new().unwrap();
        engine
            .context()
            .with(|ctx| -> Result<()> {
                for (name, collection) in [("firstDb", "fromFirst"), ("secondDb", "fromSecond")] {
                    let db = Mongo::sample(&ctx)?.database("sameName")?;
                    db.set("getCollectionNames", Function::new(ctx.clone(), move || vec![collection])?)?;
                    ctx.globals().set(name, db)?;
                }
                assert_eq!(complete(&ctx, "firstDb.from")?.1, ["fromFirst"]);
                assert_eq!(complete(&ctx, "secondDb.from")?.1, ["fromSecond"]);

                let collection = ShellClass::Collection.prototype(&ctx)?;
                ctx.globals().set("exampleCollection", Object::new_proto(ctx.clone(), Some(&collection))?)?;
                assert!(complete(&ctx, "exampleCollection.find().lim")?.1.contains(&"limit".to_owned()));
                ctx.eval::<(), _>(
                    "Object.defineProperty(exampleCollection, 'find', { get() { throw Error('getter called'); } });",
                )?;
                assert!(complete(&ctx, "exampleCollection.find().lim")?.1.is_empty());
                Ok(())
            })
            .unwrap();
    }
}
