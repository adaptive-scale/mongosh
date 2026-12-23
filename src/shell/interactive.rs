//! The interactive prompt, startup banner, and tab completion.

use std::{
    collections::BTreeSet,
    time::{Duration, Instant},
};

use rquickjs::{object::Filter, Coerced, Ctx, Error, Function, IntoJs, Object, Result, Value};

use super::{call, output, require_mongo, DIRECT_COMMANDS};
use crate::{
    active::{Active, NameCache},
    database::child_collection,
    js::{
        properties::{own_named_property, passive_property, proxy_target, PrototypeChain},
        state, Builtin, Intrinsics,
    },
    native::{direct_display, Topology},
};

/// How long completion reuses the names it read from the server.
const NAME_LIFETIME: Duration = Duration::from_secs(5);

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
    value.as_string().map(rquickjs::String::to_string).transpose()
}

pub(crate) fn prompt(ctx: &Ctx<'_>) -> Result<String> {
    if let Some(custom) = ignored(ctx, custom_prompt(ctx)).flatten() {
        return Ok(custom);
    }
    let Some(db) = crate::active::database(ctx) else { return Ok("> ".to_owned()) };
    let mongo: Object = db.get("_mongo")?;
    let uri: String = mongo.get("_uri")?;
    let host = if regex!(r"\.mongodb(-dev|-qa|-stage)?\.net(:[0-9]+)?([,/?]|$)").is_match(&uri) {
        "Atlas"
    } else if state::<Active>(ctx).enterprise.get() {
        "Enterprise"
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

fn is_enterprise(build_info: &Object<'_>) -> Result<bool> {
    let modules: Value = build_info.get("modules")?;
    let Some(modules) = modules.as_array() else { return Ok(false) };
    Ok(modules
        .iter::<Value>()
        .flatten()
        .any(|module| module.as_string().is_some_and(|name| name.to_string().is_ok_and(|name| name == "enterprise"))))
}

fn server_line<'js>(ctx: &Ctx<'js>, mongo: &Object<'js>) -> Result<String> {
    let command = Object::new(ctx.clone())?;
    command.set("buildInfo", 1)?;
    let info: Object = crate::command::run_named(mongo, "admin", command, Default::default())?;
    state::<Active>(ctx).enterprise.set(is_enterprise(&info)?);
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
    let warnings: Object =
        crate::mongo::show::for_mongo(ctx, mongo, topic, Value::new_undefined(ctx.clone()))?.get()?;
    output::show_banner(warnings.get("value")?)
}

pub(crate) fn banner(ctx: &Ctx<'_>) -> Result<String> {
    let colors = crate::settings::startup(ctx).colors;
    let green = |text: &str| if colors { format!("\x1b[38;5;35m{text}\x1b[39m") } else { text.to_owned() };
    let dim = |text: &str| if colors { format!("\x1b[2m{text}\x1b[22m") } else { text.to_owned() };
    let version = env!("CARGO_PKG_VERSION");
    let title = format!("mongo-sh {version}");
    let tagline = "MongoDB shell, written in Rust";
    let rule = "─".repeat(title.len() + tagline.len() + 9);
    let mut lines = vec![
        green(&format!("╭{rule}╮")),
        format!("{}  {}  {}  {tagline}  {}", green("│"), output::bold(&green(&title), colors), dim("·"), green("│")),
        green(&format!("╰{rule}╯")),
    ];
    let mut rows = Vec::new();
    let active = crate::active::database(ctx);
    let mongo = active.as_ref().map(|db| db.get::<_, Object>("_mongo")).transpose()?;
    if let Some(mongo) = &mongo {
        rows.push(("Connecting to", mongo.get::<_, String>("_redactedUri")?));
        if let Some(server) = ignored(ctx, server_line(ctx, mongo)) {
            rows.push(("Using MongoDB", server));
        }
    }
    rows.push(("Using mongo-sh", version.to_owned()));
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
    if !crate::settings::startup(ctx).skip_startup_warnings {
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

fn collection_names(db: &Object<'_>) -> Result<Vec<String>> {
    let ctx = db.ctx();
    let mongo: Object = db.get("_mongo")?;
    let client: Value = mongo.get("_clientId")?;
    if let Some(cache) = &*state::<Active>(ctx).collection_names.borrow() {
        let same_client = cache.client.as_ref().is_some_and(|cached| crate::js::strict_equal(&client, cached));
        if cache.owner == *db && same_client && cache.at.elapsed() <= NAME_LIFETIME {
            return Ok(cache.names.clone());
        }
    }
    let at = Instant::now();
    let Some(names) = ignored(ctx, call::<Vec<String>>(db, "getCollectionNames", ())) else {
        return Ok(Vec::new());
    };
    let cache = NameCache { owner: db.clone(), client: Some(client), names: names.clone(), at };
    state::<Active>(ctx).collection_names.replace(Some(cache));
    Ok(names)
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
    let object: Function = Builtin::Object.get(value.ctx())?;
    object.call((value,)).map(Some)
}

/// Evaluate a chain of names. Pressing Tab must not run user code, so a
/// getter or a proxy trap ends the lookup.
fn member_target<'js>(ctx: &Ctx<'js>, chain: &str) -> Result<Option<Value<'js>>> {
    let mut pieces = chain.split('.');
    let root = pieces.next().unwrap_or_default();
    let mut target: Value = match (root, passive_property(ctx.globals(), root)?) {
        ("db", _) => crate::active::database(ctx).into_js(ctx)?,
        // The shell defines these two as accessors until a script assigns them.
        ("rs", Some(property)) if property.getter.is_some() => crate::active::replica_set(ctx).into_js(ctx)?,
        ("sh", Some(property)) if property.getter.is_some() => crate::active::sharding(ctx).into_js(ctx)?,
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

pub(crate) fn complete(ctx: &Ctx<'_>, line: &str) -> Result<(usize, Vec<String>)> {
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
    use crate::classes::ShellClass;
    use crate::{engine::Engine, js::ShellSymbol};

    #[test]
    fn prompt_does_not_call_the_connections_hello_method() {
        Engine::new().unwrap().context().with(|ctx| {
            let db: Object = ctx
                .eval(
                    r"
                globalThis.helloCalled = false;
                ({_name: 'sample', _mongo: {
                    _clientId: 1,
                    _uri: 'mongodb://localhost/',
                    _hello() { helloCalled = true; return {setName: 'rs0', isWritablePrimary: true}; }
                }})
            ",
                )
                .unwrap();
            crate::active::set_database(&ctx, db).unwrap();
            assert!(!ctx.globals().get::<_, bool>("helloCalled").unwrap());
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
                let database_type = ShellSymbol::ApiType.get(&ctx);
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
