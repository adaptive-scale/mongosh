//! The interactive prompt, startup banner, and tab completion.

use std::{
    collections::BTreeSet,
    time::{SystemTime, UNIX_EPOCH},
};

use rquickjs::{object::Filter, Coerced, Ctx, Error, Function, Object, Result, Value};

use super::{call, output, require_mongo, show, DIRECT_COMMANDS};
use crate::{
    database::child_collection,
    engine::msh,
    js::{
        properties::{own_named_property, passive_property, proxy_target, PrototypeChain},
        Intrinsics,
    },
    mongo::topology::{direct_display, Topology},
};

macro_rules! regex {
    ($pattern:literal) => {{
        static REGEX: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new($pattern).expect("valid shell pattern"));
        &*REGEX
    }};
}

mod completion;

fn ignored<'js, T>(ctx: &Ctx<'js>, result: Result<T>) -> Option<T> {
    match result {
        Ok(value) => Some(value),
        Err(Error::Exception) => {
            let _ = ctx.catch();
            None
        }
        Err(_) => None,
    }
}

fn topology(mongo: &Object<'_>, uri: &str) -> Result<String> {
    let id: crate::native::ClientId = mongo.get("_clientId")?;
    let Some(topology) = crate::native::prompt_topology(id) else { return Ok(String::new()) };
    let direct = direct_display(uri);
    Ok(match topology {
        Topology::Router => if direct { "[direct: mongos]" } else { "[mongos]" }.to_owned(),
        Topology::Replica { name, role } if direct => format!("{name} [direct: {role}]"),
        Topology::Replica { name, role } => format!("{name} [{}]", if role == "other" { "secondary" } else { role }),
        Topology::Standalone => String::new(),
    })
}

fn custom_prompt(ctx: &Ctx<'_>) -> Result<Option<String>> {
    let Some(descriptor) = own_named_property(&ctx.globals(), "prompt")? else { return Ok(None) };
    let value = descriptor.value;
    let value = if let Some(function) = value.as_function() {
        let value: Value = crate::js::completion_value(function.call(())?)?;
        if let Some(promise) = value.as_promise() {
            crate::scheduler::settle(ctx, promise).map_err(|error| ctx.throw(error))?
        } else {
            value
        }
    } else {
        value
    };
    value.as_string().map(|string| string.to_string()).transpose()
}

pub fn prompt(ctx: &Ctx<'_>) -> Result<String> {
    if let Some(custom) = ignored(ctx, custom_prompt(ctx)).flatten() {
        return Ok(custom);
    }
    let internals = msh(ctx);
    let Some(db) = internals.get::<_, Option<Object>>("currentDb")? else { return Ok("> ".to_owned()) };
    let mongo: Object = db.get("_mongo")?;
    let uri: String = mongo.get("_uri")?;
    let host = if regex!(r"\.mongodb(-dev|-qa|-stage)?\.net(:[0-9]+)?([,/?]|$)").is_match(&uri) {
        "Atlas"
    } else if let Some(build) = internals.get::<_, Option<Object>>("serverBuildInfo")? {
        let modules: Value = build.get("modules")?;
        if modules.as_array().is_some_and(|array| {
            array.iter::<Value>().any(|value| {
                value.is_ok_and(|value| {
                    value.as_string().is_some_and(|value| value.to_string().is_ok_and(|value| value == "enterprise"))
                })
            })
        }) {
            "Enterprise"
        } else {
            ""
        }
    } else {
        ""
    };
    let label = ignored(ctx, topology(&mongo, &uri)).unwrap_or_default();
    let database: String = db.get("_name")?;
    Ok(format!(
        "{}> ",
        [host, label.as_str(), database.as_str()]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    ))
}

fn server_line<'js>(ctx: &Ctx<'js>, mongo: &Object<'js>) -> Result<String> {
    let command = Object::new(ctx.clone())?;
    command.set("buildInfo", 1)?;
    let info: Object = crate::command::run_named(mongo, "admin", command, Default::default())?;
    msh(ctx).set("serverBuildInfo", info.clone())?;
    let version = info.get::<_, Coerced<String>>("version")?.0;
    let hello: Object = call(mongo, "_hello", ())?;
    Ok(match Topology::from_hello(&hello)? {
        Topology::Router => format!("{version}  (mongos)"),
        Topology::Replica { name, role } => format!("{version}  (replica set {name}, {role})"),
        Topology::Standalone => format!("{version}  (standalone)"),
    })
}

fn startup_warnings<'js>(ctx: &Ctx<'js>, mongo: Object<'js>) -> Result<String> {
    let topic = rquickjs::String::from_str(ctx.clone(), "startupWarnings")?.into_value();
    let warnings: Object = show::for_mongo(ctx, mongo, topic, Value::new_undefined(ctx.clone()))?.get()?;
    output::show_banner(warnings.get("value")?)
}

pub fn banner(ctx: &Ctx<'_>) -> Result<String> {
    let internals = msh(ctx);
    let config: Object = internals.get("config")?;
    let colors = config.get::<_, Coerced<bool>>("colors")?.0;
    let green = |text: &str| if colors { format!("\x1b[38;5;35m{text}\x1b[39m") } else { text.to_owned() };
    let dim = |text: &str| if colors { format!("\x1b[2m{text}\x1b[22m") } else { text.to_owned() };
    let version: String = internals.get("version")?;
    let title = format!("mongo-sh {version}");
    let tagline = "MongoDB shell, written in Rust";
    let rule = "─".repeat(title.len() + tagline.len() + 9);
    let mut lines = vec![
        green(&format!("╭{rule}╮")),
        format!("{}  {}  {}  {tagline}  {}", green("│"), output::bold(&green(&title), colors), dim("·"), green("│")),
        green(&format!("╰{rule}╯")),
    ];
    let mut rows = Vec::new();
    let active = internals.get::<_, Option<Object>>("currentDb")?;
    let mongo = active.as_ref().map(|db| db.get::<_, Object>("_mongo")).transpose()?;
    if let Some(mongo) = &mongo {
        rows.push(("Connecting to", mongo.get::<_, String>("_redactedUri")?));
        if let Some(server) = ignored(ctx, server_line(ctx, mongo)) {
            rows.push(("Using MongoDB", server));
        }
    }
    rows.push(("Using mongo-sh", version));
    rows.push(("Database", if let Some(db) = active { db.get("_name")? } else { "not connected (--nodb)".to_owned() }));
    let width = rows.iter().map(|(label, _)| label.len() + 1).max().unwrap_or(0);
    lines.push(String::new());
    for (label, value) in rows {
        lines.push(format!("  {}  {value}", dim(&format!("{:<width$}", format!("{label}:")))));
    }
    lines.push(String::new());
    lines.push(format!(
        "  {} help {} show dbs {} exit {}",
        dim("Type"),
        dim("for commands,"),
        dim("to list databases,"),
        dim("to quit.")
    ));
    let skip_warnings = super::config::config(ctx)?.get::<_, Option<bool>>("skipStartupWarnings")?.unwrap_or(false);
    if !skip_warnings {
        if let Some(warnings) =
            mongo.and_then(|mongo| ignored(ctx, startup_warnings(ctx, mongo))).filter(|warnings| !warnings.is_empty())
        {
            lines.push(String::new());
            lines.push(warnings.strip_suffix('\n').unwrap_or(&warnings).to_owned());
        }
    }
    lines.push(String::new());
    Ok(lines.join("\n"))
}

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

fn now_seconds() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs_f64()
}

fn collection_names(db: &Object<'_>) -> Result<Vec<String>> {
    let ctx = db.ctx();
    let internals = msh(ctx);
    let mongo: Object = db.get("_mongo")?;
    let client: Value = mongo.get("_clientId")?;
    let now = now_seconds();
    if let Some(cache) = internals.get::<_, Option<Object>>("collectionNameCache")? {
        if cache.get::<_, Object>("db")? == *db
            && crate::js::strict_equal(&client, &cache.get("client")?)
            && now - cache.get::<_, f64>("at")? <= 5.0
        {
            return cache.get("names");
        }
    }
    let Some(names) = ignored(ctx, call::<Vec<String>>(db, "getCollectionNames", ())) else {
        return Ok(Vec::new());
    };
    let cache = Object::new(ctx.clone())?;
    cache.set("at", now)?;
    cache.set("db", db.clone())?;
    cache.set("client", client)?;
    cache.set("names", names.clone())?;
    internals.set("collectionNameCache", cache)?;
    Ok(names)
}

fn property_names(object: Object<'_>) -> Result<BTreeSet<String>> {
    let object_proto = Intrinsics::get(object.ctx())?.object_prototype()?;
    let mut names = BTreeSet::new();
    for current in PrototypeChain::passive(object)? {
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

fn after_call<'js>(ctx: &Ctx<'js>, prefix: &str) -> Result<Option<Object<'js>>> {
    let mut depth = 0;
    for (index, ch) in prefix.char_indices().rev() {
        match ch {
            ')' => depth += 1,
            '(' => {
                depth -= 1;
                if depth == 0 {
                    let Some(member) = regex!(r"([A-Za-z_$][A-Za-z0-9_$]*)$").find(&prefix[..index]) else {
                        return Ok(None);
                    };
                    let Some(receiver) = prefix[..member.start()].trim_end().strip_suffix('.') else {
                        return Ok(None);
                    };
                    let receiver = receiver.trim_end();
                    let object = if receiver.ends_with(')') {
                        after_call(ctx, receiver)?
                    } else if let Some(chain) =
                        regex!(r"[A-Za-z_$][A-Za-z0-9_$]*(?:\.[A-Za-z_$][A-Za-z0-9_$]*)*$").find(receiver)
                    {
                        member_target(ctx, chain.as_str())?.and_then(Value::into_object)
                    } else {
                        None
                    };
                    if let Some(object) = object {
                        let prototype = crate::help::completion_result(&object, member.as_str())?;
                        if prototype.is_some() {
                            let args = &prefix[index + 1..prefix.len() - 1];
                            if let Some(database) = completion::sibling_database(&object, member.as_str(), args)? {
                                return Ok(Some(database));
                            }
                        }
                        return Ok(prototype);
                    }
                    return Ok(None);
                }
            }
            _ => {}
        }
    }
    Ok(None)
}

/// The object whose properties a value offers, looking through proxies.
fn boxed(value: Value<'_>) -> Result<Option<Object<'_>>> {
    let Some(value) = proxy_target(value).filter(|value| !value.is_null() && !value.is_undefined()) else {
        return Ok(None);
    };
    let object: Function = value.ctx().globals().get("Object")?;
    object.call((value,)).map(Some)
}

/// Evaluate a chain of names. Pressing Tab must not run user code, so a
/// getter or a proxy trap ends the lookup.
fn member_target<'js>(ctx: &Ctx<'js>, chain: &str) -> Result<Option<Value<'js>>> {
    let mut pieces = chain.split('.');
    let root = pieces.next().unwrap_or_default();
    let mut target: Value = match (root, passive_property(ctx.globals(), root)?) {
        ("db", _) => msh(ctx).get("currentDb")?,
        // The shell defines these two as accessors until a script assigns them.
        ("rs" | "sh", Some(property)) if property.getter.is_some() => msh(ctx).get(root)?,
        (_, Some(property)) => property.value,
        (_, None) => return Ok(None),
    };
    for piece in pieces {
        let Some(object) = boxed(target)? else { return Ok(None) };
        target = match passive_property(object.clone(), piece)? {
            Some(property) => property.value,
            None => match child_collection(&object, piece)? {
                Some(collection) => collection.into_value(),
                None => return Ok(None),
            },
        };
    }
    Ok(boxed(target)?.map(Object::into_value))
}

pub fn complete(ctx: &Ctx<'_>, line: &str) -> Result<(usize, Vec<String>)> {
    if let Some(entry) = regex!(r"^\s*use\s+(\S*)$").captures(line) {
        let mut names =
            ignored(ctx, require_mongo(ctx.clone()).and_then(|mongo| call::<Vec<String>>(&mongo, "getDBNames", ())))
                .unwrap_or_default();
        names.retain(|name| name.starts_with(&entry[1]));
        names.sort();
        return Ok((line.len() - entry[1].len(), names));
    }
    if let Some(entry) = regex!(r"^\s*show\s+(\S*)$").captures(line) {
        let names =
            SHOW_TOPICS.iter().filter(|name| name.starts_with(&entry[1])).map(|name| (*name).to_owned()).collect();
        return Ok((line.len() - entry[1].len(), names));
    }
    if let Some(entry) =
        regex!(r"(?:([A-Za-z_$][A-Za-z0-9_$]*(?:\.[A-Za-z_$][A-Za-z0-9_$]*)*)|(\)))?\.([A-Za-z0-9_$]*)$").captures(line)
    {
        let target = if let Some(paren) = entry.get(2) {
            ignored(ctx, after_call(ctx, &line[..paren.end()])).flatten()
        } else if let Some(chain) = entry.get(1) {
            ignored(ctx, member_target(ctx, chain.as_str())).flatten().and_then(Value::into_object)
        } else {
            None
        };
        if let Some(target) = target {
            let mut names = property_names(target.clone())?;
            let kind: Option<String> = crate::help::shell_type(target.as_value())?.get()?;
            if kind.as_deref() == Some("Database") && target.contains_key("_mongo")? {
                names.extend(collection_names(&target)?.into_iter().filter(|name| identifier(name)));
            }
            let names = names.into_iter().filter(|name| name.starts_with(&entry[3])).collect();
            return Ok((line.len() - entry[3].len(), names));
        }
        return Ok((line.len(), Vec::new()));
    }
    if let Some(partial) = regex!(r"([A-Za-z_$][A-Za-z0-9_$]*)$").find(line) {
        if let Some(names) = completion::arguments(ctx, line, partial.start())? {
            return Ok((partial.start(), names));
        }
        let globals = ctx.globals();
        let mut names = globals.own_keys::<String>(Filter::new().string()).collect::<Result<BTreeSet<_>>>()?;
        names.extend(KEYWORDS.iter().map(|word| (*word).to_owned()));
        if regex!(r"^\s*[A-Za-z_$][A-Za-z0-9_$]*$").is_match(line) {
            names.extend(DIRECT_COMMANDS.iter().map(|name| (*name).to_owned()));
        }
        let names = names
            .into_iter()
            .filter(|name| name.starts_with(partial.as_str()) && !name.starts_with("__") && identifier(name))
            .collect();
        return Ok((partial.start(), names));
    }
    Ok((line.len(), Vec::new()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{engine::Engine, js::ShellSymbol};

    #[test]
    fn prompt_does_not_call_the_connections_hello_method() {
        Engine::new().unwrap().context().with(|ctx| {
            let called: bool = ctx
                .eval(
                    r#"
                globalThis.helloCalled = false;
                __msh.currentDb = {_name: 'sample', _mongo: {
                    _clientId: 1,
                    _uri: 'mongodb://localhost/',
                    _hello() { helloCalled = true; return {setName: 'rs0', isWritablePrimary: true}; }
                }};
                helloCalled
            "#,
                )
                .unwrap();
            assert!(!called);
            assert_eq!(prompt(&ctx).unwrap(), "sample> ");
            assert!(!ctx.globals().get::<_, bool>("helloCalled").unwrap());
        });
    }

    #[test]
    fn completion_uses_receiver_identity_and_registered_methods() {
        let engine = Engine::new().unwrap();
        engine
            .context()
            .with(|ctx| -> Result<()> {
                let database_type = ShellSymbol::ApiType.get(&ctx)?;
                for (name, collection) in [("firstDb", "fromFirst"), ("secondDb", "fromSecond")] {
                    let db = Object::new(ctx.clone())?;
                    db.set(database_type.clone(), "Database")?;
                    db.set("_name", "sameName")?;
                    db.set("_mongo", crate::js::object!(&ctx; "_clientId" => 1))?;
                    db.set("getCollectionNames", Function::new(ctx.clone(), move || vec![collection])?)?;
                    ctx.globals().set(name, db)?;
                }
                assert_eq!(complete(&ctx, "firstDb.from")?.1, ["fromFirst"]);
                assert_eq!(complete(&ctx, "secondDb.from")?.1, ["fromSecond"]);

                let collection = msh(&ctx).get::<_, Object>("Collection")?.get::<_, Object>("prototype")?;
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
