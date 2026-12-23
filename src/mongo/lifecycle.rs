//! Construct, connect, replace, and close shell-owned Mongo connections.

use mongodb::bson::doc;
use rquickjs::{
    function::{Rest, This},
    Coerced, Ctx, Function, Object, Promise, Result, Value,
};

use super::fle_unavailable;
use crate::{
    connection_string::ReadOptions,
    errors,
    handles::{Address, Mongo},
    js::{argument, call, constructor_prototype, install, js_state, object, state, truthy, Builtin},
    native, session_log,
};

/// The prototype of the promise that `Mongo.close()` returns.
struct ClosePromise<'js>(Object<'js>);

js_state!(ClosePromise);

pub(super) fn register_close_promise<'js>(ctx: &Ctx<'js>) -> Result<()> {
    // mongosh exposes close()'s host-realm Promise to the script realm.
    let close_promise_prototype: Object = ctx.eval(
        r"(() => {
            const HostPromise = class Promise extends globalThis.Promise {};
            const descriptors = Object.getOwnPropertyDescriptors(globalThis.Promise.prototype);
            delete descriptors.constructor;
            Object.setPrototypeOf(HostPromise.prototype, Object.prototype);
            Object.defineProperties(HostPromise.prototype, descriptors);
            return HostPromise.prototype;
        })()",
    )?;
    install(ctx, ClosePromise(close_promise_prototype))
}

pub(super) fn constructor_mongo<'js>(
    ctx: Ctx<'js>,
    This(receiver): This<Value<'js>>,
    Rest(args): Rest<Value<'js>>,
) -> Result<Mongo<'js>> {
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
    let prototype = constructor_prototype(&ctx, &receiver)?;
    let server_api = options
        .as_object()
        .map(|options| options.get::<_, Value>("api"))
        .transpose()?
        .unwrap_or_else(|| Value::new_undefined(ctx.clone()));
    let server_api = if truthy(&server_api)? {
        server_api
    } else if let Some(api) = &crate::settings::startup(&ctx).server_api {
        object!(&ctx; "version" => api.version.as_str(), "strict" => api.strict, "deprecationErrors" => api.deprecation_errors)
            .into_value()
    } else {
        Value::new_undefined(ctx.clone())
    };
    let address = Address { uri: normalized.get("uri")?, redacted: normalized.get("redacted")? };
    session_log::event(session_log::Event::Connect, Some(doc! { "connectionUri": &address.redacted }));
    let connection = native::connect(&ctx, &address.uri, &server_api)?;
    let read_options = ReadOptions::from_uri(&address.uri);
    let mongo = Mongo::new(&prototype, address, server_api, &connection)?;
    super::preferences::apply_uri_read_options(&mongo, read_options)?;
    connection.client.publish();
    Ok(mongo)
}

/// Connect again with other credentials. The sessions of the previous client end.
pub(crate) fn reconnect<'js>(mongo: &Mongo<'js>, changes: &Object<'js>) -> Result<()> {
    let ctx = mongo.ctx();
    let previous = mongo.client();
    let rewritten = native::with_credentials(ctx, &mongo.uri(), changes)?;
    let address = Address { uri: rewritten.get("uri")?, redacted: rewritten.get("redacted")? };
    let replacement = native::connect(ctx, &address.uri, &mongo.server_api())?;
    end_sessions(mongo)?;
    mongo.replace_client(address, replacement.client.id());
    replacement.client.publish();
    native::client_close(previous);
    Ok(())
}

pub(super) fn close(This(mongo): This<Mongo<'_>>) -> Result<Promise<'_>> {
    let ctx = mongo.ctx();
    let (promise, resolve, reject) = ctx.promise()?;
    promise.set_prototype(Some(&state::<ClosePromise>(ctx).0))?;
    let result = (|| {
        if !mongo.closed() {
            end_sessions(&mongo)?;
            native::client_close(mongo.client());
            mongo.set_closed();
        }
        Ok(())
    })();
    match result {
        Ok(()) => resolve.call::<_, ()>(())?,
        Err(error) => reject.call::<_, ()>((crate::js::thrown_value(ctx, error),))?,
    }
    Ok(promise)
}

pub(super) fn end_sessions(mongo: &Mongo<'_>) -> Result<()> {
    // Each session removes itself from the connection's list.
    for session in mongo.sessions() {
        call::<()>(&session, "endSession", ())?;
    }
    Ok(())
}
