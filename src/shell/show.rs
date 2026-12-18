//! The data displayed by the shell's `show` commands.

use rquickjs::{function::Rest, Coerced, Constructor, Ctx, Error, Object, Result, Value};

use super::{argument, call, shell_error};
use crate::engine::msh;

macro_rules! object {
    ($ctx:expr; $($key:expr => $value:expr),* $(,)?) => {{
        let object = Object::new($ctx.clone())?;
        $(object.set($key, $value)?;)*
        object
    }};
}

fn result<'js>(ctx: &Ctx<'js>, kind: &str, value: impl rquickjs::IntoJs<'js>) -> Result<Value<'js>> {
    let constructor: Constructor = msh(ctx).get("CommandResult")?;
    constructor.construct((kind, value))
}

fn admin_field<'js>(db: &Object<'js>, name: &str, field: &str) -> Result<Value<'js>> {
    let command = object!(db.ctx(); "getLog" => name);
    call::<Object>(db, "adminCommand", (command,))?.get(field)
}

fn show_profile<'js>(ctx: &Ctx<'js>, db: &Object<'js>) -> Result<Value<'js>> {
    let profile: Object = call(db, "getCollection", ("system.profile",))?;
    let count: Value = call(&profile, "countDocuments", (Object::new(ctx.clone())?,))?;
    let summary = object!(ctx; "count" => count.clone());
    if count.as_number() != Some(0.0) {
        let query = object!(ctx; "millis" => object!(ctx; "$gt" => 0));
        let cursor: Object = call(&profile, "find", (query,))?;
        let sorted: Object = call(&cursor, "sort", (object!(ctx; "$natural" => -1),))?;
        let limited: Object = call(&sorted, "limit", (5,))?;
        summary.set("result", call::<Value>(&limited, "toArray", ())?)?;
    }
    result(ctx, "ShowProfileResult", summary)
}

fn startup_warnings<'js>(ctx: &Ctx<'js>, db: &Object<'js>) -> Result<Value<'js>> {
    let warnings = admin_field(db, "startupWarnings", "log")?;
    let Some(warnings) = warnings.as_array().filter(|warnings| !warnings.is_empty()) else {
        return result(ctx, "ShowBannerResult", Value::new_null(ctx.clone()));
    };
    let json: Object = ctx.globals().get("JSON")?;
    let mut content = Vec::new();
    for line in warnings.iter::<Value>() {
        let line = line?;
        let parsed = (|| {
            let entry: Object = call(&json, "parse", (line.clone(),))?;
            let stamp: Object = entry.get("t")?;
            let date: Coerced<String> = stamp.get("$date")?;
            let message: Coerced<String> = entry.get("msg")?;
            Ok(format!("{}: {}", date.0, message.0))
        })();
        let text = match parsed {
            Ok(text) => text,
            Err(error) => {
                if matches!(error, Error::Exception) {
                    let _ = ctx.catch();
                }
                line.get::<Coerced<String>>()?.0
            }
        };
        content.push(text);
    }
    let message = object!(ctx;
        "header" => "The server generated these startup warnings when booting",
        "content" => content.join("\n"),
    );
    result(ctx, "ShowBannerResult", message)
}

pub fn for_mongo<'js>(ctx: &Ctx<'js>, mongo: Object<'js>, command: Value<'js>, arg: Value<'js>) -> Result<Value<'js>> {
    let current: Option<Object> = msh(ctx).get("currentDb")?;
    let db = match current {
        Some(db) if db.get::<_, Object>("_mongo")? == mongo => db,
        _ => call(&mongo, "getDB", (mongo.get::<_, Value>("_defaultDatabase")?,))?,
    };
    let topic = command.as_string().map(|command| command.to_string()).transpose()?;
    match topic.as_deref() {
        Some("databases" | "dbs") => {
            let command = object!(ctx; "listDatabases" => 1);
            let options = object!(ctx; "readPreference" => object!(ctx; "mode" => "primaryPreferred"));
            let reply: Object = call(&mongo, "_run", ("admin", command, options))?;
            result(ctx, "ShowDatabasesResult", reply.get::<_, Value>("databases")?)
        }
        Some("collections" | "tables") => {
            result(ctx, "ShowCollectionsResult", call::<Value>(&db, "_getCollectionNamesWithTypes", ())?)
        }
        Some("profile") => show_profile(ctx, &db),
        Some("users") => result(ctx, "ShowResult", call::<Object>(&db, "getUsers", ())?.get::<_, Value>("users")?),
        Some("roles") => {
            let options = object!(ctx; "showBuiltinRoles" => true);
            let roles = call::<Object>(&db, "getRoles", (options,))?.get::<_, Value>("roles")?;
            result(ctx, "ShowResult", roles)
        }
        Some("log") => {
            let name = if arg.get::<Coerced<bool>>()?.0 {
                arg
            } else {
                rquickjs::String::from_str(ctx.clone(), "global")?.into_value()
            };
            let command = object!(ctx; "getLog" => name);
            let log = call::<Object>(&db, "adminCommand", (command,))?.get::<_, Value>("log")?;
            result(ctx, "ShowResult", log)
        }
        Some("logs") => result(ctx, "ShowResult", admin_field(&db, "*", "names")?),
        Some("startupWarnings") => startup_warnings(ctx, &db),
        _ => {
            let command = command.get::<Coerced<String>>()?.0;
            Err(shell_error(ctx, &format!("'{command}' is not a valid argument for \"show\"."), "COMMON-10001"))
        }
    }
}

pub fn binding<'js>(ctx: Ctx<'js>, mongo: Object<'js>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    for_mongo(&ctx, mongo, argument(&ctx, &args, 0), argument(&ctx, &args, 1))
}
