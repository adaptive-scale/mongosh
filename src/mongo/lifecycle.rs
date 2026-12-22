//! Construct, connect, replace, and close shell-owned Mongo connections.

use rquickjs::{
    function::{Rest, This},
    Array, Coerced, Ctx, Function, Object, Promise, Result, Value,
};

use super::fle_unavailable;
use crate::{
    errors::{self, ErrorClass},
    js::{argument, call, constructor_prototype, hidden as hide, install, js_state, object, state, truthy, Builtin},
    native,
};

/// The prototype of the promise that `Mongo.close()` returns.
struct ClosePromise<'js>(Object<'js>);

js_state!(ClosePromise);

pub(super) fn register_close_promise<'js>(ctx: &Ctx<'js>) -> Result<()> {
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
    install(ctx, ClosePromise(close_promise_prototype))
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
                Builtin::String.get::<Function>(&ctx)?.call((uri,))?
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
    let server_api = options
        .as_object()
        .map(|options| options.get::<_, Value>("api"))
        .transpose()?
        .unwrap_or_else(|| Value::new_undefined(ctx.clone()));
    let server_api = if truthy(&server_api)? {
        server_api
    } else if let Some(api) = &crate::shell::config::startup(&ctx).server_api {
        object!(&ctx; "version" => api.version.as_str(), "strict" => api.strict, "deprecationErrors" => api.deprecation_errors)
            .into_value()
    } else {
        Value::new_undefined(ctx.clone())
    };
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
    super::preferences::apply_uri_read_options(&mongo, &uri)?;
    mongo.set("_clientId", info.client.id())?;
    info.client.publish();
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
        return Err(errors::thrown(
            mongo.ctx(),
            ErrorClass::MongoNotConnectedError,
            "Client must be connected before running operations",
        ));
    }
    Ok(())
}

pub(super) fn close(This(mongo): This<Object<'_>>) -> Result<Promise<'_>> {
    let ctx = mongo.ctx();
    let (promise, resolve, reject) = ctx.promise()?;
    promise.set_prototype(Some(&state::<ClosePromise>(ctx).0))?;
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
