//! Construct, connect, replace, and close shell-owned Mongo connections.

use rquickjs::{
    function::{Rest, This},
    object::Property,
    Array, Coerced, Ctx, Function, Object, Promise, Result, Value,
};

use crate::{
    engine::msh,
    errors,
    js::{argument, call, constructor_prototype, hidden as hide, object, truthy},
    native,
};

use super::{fle_unavailable, thrown};

pub(super) fn register_close_promise<'js>(ctx: &Ctx<'js>, internals: &Object<'js>) -> Result<()> {
    // mongosh exposes close()'s host-realm Promise to the script realm.
    let close_promise_prototype: Object = ctx.eval(
        r#"(() => {
            const HostPromise = class Promise extends globalThis.Promise {};
            const descriptors = Object.getOwnPropertyDescriptors(globalThis.Promise.prototype);
            delete descriptors.constructor;
            Object.setPrototypeOf(HostPromise.prototype, Object.prototype);
            Object.defineProperties(HostPromise.prototype, descriptors);
            return HostPromise.prototype;
        })()"#,
    )?;
    internals.prop("closePromisePrototype", Property::from(close_promise_prototype))
}

pub(super) fn constructor_mongo<'js>(
    ctx: Ctx<'js>,
    This(receiver): This<Value<'js>>,
    Rest(args): Rest<Value<'js>>,
) -> Result<Object<'js>> {
    let uri = argument(&ctx, &args, 0);
    let fle = argument(&ctx, &args, 1);
    let options = argument(&ctx, &args, 2);
    let normalized =
        if uri.as_object().is_some_and(|obj| obj.get::<_, Coerced<bool>>("__normalized").is_ok_and(|value| value.0)) {
            uri.get::<Object>()?
        } else {
            let uri = if uri.is_undefined() || uri.is_null() {
                String::new()
            } else {
                ctx.globals().get::<_, Function>("String")?.call((uri,))?
            };
            native::normalize_uri(&ctx, uri)?
        };
    if truthy(&fle)? {
        for key in ["keyVaultNamespace", "kmsProviders"] {
            if fle
                .as_object()
                .map(|options| options.get::<_, Value>(key))
                .transpose()?
                .is_none_or(|value| value.is_undefined())
            {
                return Err(errors::invalid(&ctx, format!("Missing required property: \"{key}\"")));
            }
        }
        return Err(fle_unavailable(&ctx));
    }
    let mongo = Object::new(ctx.clone())?;
    let proto = constructor_prototype(&ctx, &receiver)?;
    mongo.set_prototype(Some(&proto))?;
    let internals = msh(&ctx);
    let config: Object = internals.get("config")?;
    let server_api = options
        .as_object()
        .map(|options| options.get::<_, Value>("api"))
        .transpose()?
        .unwrap_or_else(|| Value::new_undefined(ctx.clone()));
    let mut server_api = if truthy(&server_api)? { server_api } else { config.get("serverApi")? };
    if !truthy(&server_api)? {
        server_api = Value::new_undefined(ctx.clone());
    }
    hide(&mongo, "_uri", normalized.get::<_, Value>("uri")?)?;
    hide(&mongo, "_redactedUri", normalized.get::<_, Value>("redacted")?)?;
    hide(&mongo, "_clientId", Value::new_null(ctx.clone()))?;
    hide(&mongo, "_databases", Object::new_proto(ctx.clone(), None)?)?;
    hide(&mongo, "_sessions", Array::new(ctx.clone())?)?;
    for field in ["_readPref", "_readConcern", "_writeConcern"] {
        hide(&mongo, field, Value::new_undefined(ctx.clone()))?;
    }
    hide(&mongo, "_serverApi", server_api)?;
    hide(&mongo, "_closed", false)?;
    hide(&mongo, "_helloCache", Value::new_null(ctx.clone()))?;
    hide(&mongo, "_helloAt", 0)?;
    call::<Value>(&mongo, "_connect", ())?;
    Ok(mongo)
}

pub(super) fn connect(This(mongo): This<Object<'_>>) -> Result<()> {
    let ctx = mongo.ctx();
    let uri: String = mongo.get("_uri")?;
    let info = native::connect(ctx, &uri, &mongo.get("_serverApi")?)?;
    let default = info.default_database.as_deref().filter(|name| !name.is_empty()).unwrap_or("test");
    hide(&mongo, "_defaultDatabase", default)?;
    hide(&mongo, "_hosts", info.hosts)?;
    if let Some(concern) = info.write_concern {
        mongo.set("_writeConcern", concern)?;
    }
    apply_uri_read_options(&mongo, &uri)?;
    mongo.set("_clientId", info.client.id())?;
    info.client.publish();
    Ok(())
}

fn apply_uri_read_options(mongo: &Object<'_>, uri: &str) -> Result<()> {
    let ctx = mongo.ctx();
    let options = crate::connection_string::ReadOptions::from_uri(uri);
    if let Some(mode) = options.preference.first().filter(|mode| options.preference.len() == 1 && *mode != "primary") {
        let preference = object!(ctx; "mode" => mode.as_str());
        if !options.tags.is_empty() {
            let sets = Array::new(ctx.clone())?;
            for (index, tag) in options.tags.iter().enumerate() {
                let set = Object::new(ctx.clone())?;
                for pair in tag.split(',').filter(|pair| !pair.is_empty()) {
                    let mut parts = pair.split(':');
                    let key = parts.next().unwrap_or_default();
                    match parts.next() {
                        Some(value) => set.set(key, value)?,
                        None => set.set(key, Value::new_undefined(ctx.clone()))?,
                    }
                }
                sets.set(index, set)?;
            }
            preference.set("tagSet", sets)?;
        }
        if !options.max_staleness.is_empty() {
            let number: Function = ctx.globals().get("Number")?;
            preference.set("maxStalenessSeconds", number.call::<_, Value>((options.max_staleness.join(","),))?)?;
        }
        mongo.set("_readPref", preference)?;
    }
    let levels = options.concern;
    match levels.as_slice() {
        [] => {}
        [level] if level.is_empty() => {}
        [level] => mongo.set("_readConcern", object!(ctx; "level" => level.as_str()))?,
        _ => mongo.set("_readConcern", object!(ctx; "level" => levels))?,
    }
    Ok(())
}

pub(super) fn reconnect<'js>(This(mongo): This<Object<'js>>, changes: Object<'js>) -> Result<()> {
    let ctx = mongo.ctx();
    let previous: native::ClientId = mongo.get("_clientId")?;
    let rewritten = native::with_credentials(ctx, &mongo.get::<_, String>("_uri")?, &changes)?;
    let uri: String = rewritten.get("uri")?;
    let redacted: String = rewritten.get("redacted")?;
    let replacement = native::connect(ctx, &uri, &mongo.get("_serverApi")?)?;
    end_sessions(&mongo)?;
    mongo.set("_uri", uri)?;
    mongo.set("_redactedUri", redacted)?;
    mongo.set("_helloCache", Value::new_null(ctx.clone()))?;
    mongo.set("_clientId", replacement.client.id())?;
    replacement.client.publish();
    native::client_close(previous);
    Ok(())
}

pub(super) fn assert_open(This(mongo): This<Object<'_>>) -> Result<()> {
    if mongo.get::<_, Coerced<bool>>("_closed")?.0 {
        return Err(thrown(
            mongo.ctx(),
            "MongoNotConnectedError",
            "Client must be connected before running operations",
        ));
    }
    Ok(())
}

pub(super) fn close(This(mongo): This<Object<'_>>) -> Result<Promise<'_>> {
    let ctx = mongo.ctx();
    let (promise, resolve, reject) = ctx.promise()?;
    let prototype = msh(ctx).get::<_, Object>("closePromisePrototype")?;
    promise.set_prototype(Some(&prototype))?;
    let result = (|| {
        if !mongo.get::<_, Coerced<bool>>("_closed")?.0 {
            end_sessions(&mongo)?;
            native::client_close(mongo.get("_clientId")?);
            mongo.set("_closed", true)?;
        }
        Ok(())
    })();
    match result {
        Ok(()) => resolve.call::<_, ()>(())?,
        Err(error) => reject.call::<_, ()>((crate::engine::thrown_value(ctx, error),))?,
    }
    Ok(promise)
}

pub(super) fn end_sessions(mongo: &Object<'_>) -> Result<()> {
    let sessions: Array = mongo.get("_sessions")?;
    // Each endSession removes itself from the connection's list.
    for session in sessions.iter::<Object>().collect::<Result<Vec<_>>>()? {
        call::<()>(&session, "endSession", ())?;
    }
    Ok(())
}
