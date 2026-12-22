//! MongoDB client sessions and shell transaction callbacks.

use rquickjs::{
    function::{Rest, This},
    object::Property,
    Array, Coerced, Constructor, Ctx, Error, Exception, Function, Object, Result, Value,
};

use crate::js::{argument, call, pick};
use crate::{engine::msh, errors, help, native};

mod transaction;

fn thrown(ctx: &Ctx<'_>, class: &str, message: impl Into<String>) -> Error {
    let message = message.into();
    if class == "MongoshInvalidInputError" {
        errors::invalid(ctx, message)
    } else {
        errors::raise(ctx, class, (message,))
    }
}

fn required<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], name: &str) -> Result<Value<'js>> {
    crate::errors::required_first(ctx, args, "Session", name)
}

fn new_session<'js>(
    ctx: Ctx<'js>,
    This(receiver): This<Value<'js>>,
    Rest(args): Rest<Value<'js>>,
) -> Result<Object<'js>> {
    let mongo: Object = required(&ctx, &args, "constructor")?.get()?;
    let options = argument(&ctx, &args, 1);
    if options.is_null() {
        return Err(Exception::throw_type(&ctx, "Cannot read properties of null (reading 'readConcern')"));
    }
    let defaults = pick(&ctx, options.clone(), &["readConcern", "writeConcern", "readPreference", "maxCommitTimeMS"])?;
    let opts = Object::new(ctx.clone())?;
    if defaults.keys::<String>().next().transpose()?.is_some() {
        opts.set("defaultTransactionOptions", defaults)?;
    }
    for property in pick(&ctx, options, &["causalConsistency", "snapshot"])?.props::<String, Value>() {
        let (key, value) = property?;
        opts.set(key, value)?;
    }
    if opts.get::<_, Value>("causalConsistency")?.as_bool() == Some(true)
        && opts.get::<_, Value>("snapshot")?.as_bool() == Some(true)
    {
        return Err(thrown(
            &ctx,
            "MongoInvalidArgumentError",
            "Properties \"causalConsistency\" and \"snapshot\" are mutually exclusive",
        ));
    }
    let session = Object::new(ctx.clone())?;
    // The constructor records the session on the client, so install the
    // prototype before publishing it through the client's session list.
    let proto = crate::js::constructor_prototype(&ctx, &receiver)?;
    session.set_prototype(Some(&proto))?;
    let started = native::session_start(&ctx, mongo.get("_clientId")?, &opts)?;
    session.prop("_mongo", Property::from(mongo.clone()).writable().configurable())?;
    session.prop("_options", Property::from(opts).writable().configurable())?;
    session.prop("_handle", Property::from(started.handle.id()).writable().configurable())?;
    session.prop("_ended", Property::from(false).writable().configurable())?;
    session.prop("_inTransaction", Property::from(false).writable().configurable())?;
    session
        .prop("_untypedOperationTime", Property::from(Value::new_undefined(ctx.clone())).writable().configurable())?;
    session.prop("_databases", Property::from(Object::new_proto(ctx.clone(), None)?).writable().configurable())?;
    session.set("id", started.id)?;
    let sessions: Array = mongo.get("_sessions")?;
    sessions.set(sessions.len(), session.clone())?;
    started.handle.publish();
    Ok(session)
}

fn assert_active(This(session): This<Object<'_>>) -> Result<()> {
    if session.get::<_, Coerced<bool>>("_ended")?.0 {
        return Err(thrown(session.ctx(), "MongoExpiredSessionError", "Use of expired sessions is not permitted"));
    }
    Ok(())
}

fn get_database<'js>(This(session): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let ctx = session.ctx();
    let name = required(ctx, &args, "getDatabase")?;
    let Some(name) = name.as_string() else {
        let kind = crate::js::typeof_name(&name);
        return Err(thrown(
            ctx,
            "MongoshInvalidInputError",
            format!("Argument at position 0 must be of type string, got {kind} instead (Session.getDatabase)"),
        ));
    };
    let internals = msh(ctx);
    let valid: Function = internals.get("isValidDatabaseName")?;
    if !valid.call::<_, bool>((name.clone(),))? {
        return Err(thrown(ctx, "MongoshInvalidInputError", format!("Invalid database name: {}", name.to_string()?)));
    }
    crate::database::cached(crate::database::Owner::Session(&session), &name.to_string()?)
}

fn end_session(This(session): This<Object<'_>>) -> Result<()> {
    let ctx = session.ctx();
    if session.get::<_, Coerced<bool>>("_ended")?.0 {
        return Ok(());
    }
    if session.get::<_, Coerced<bool>>("_inTransaction")?.0
        && matches!(call::<()>(&session, "abortTransaction", ()), Err(Error::Exception))
    {
        ctx.catch();
    }
    let transaction = native::session_end(session.get("_handle")?);
    session.prop("_endedTransaction", Property::from(transaction).writable().configurable())?;
    session.set("_ended", true)?;
    let mongo: Object = session.get("_mongo")?;
    let sessions: Object = mongo.get("_sessions")?;
    let index: i32 = call(&sessions, "indexOf", (session.clone(),))?;
    if index != -1 {
        call::<Value>(&sessions, "splice", (index, 1))?;
    }
    Ok(())
}

fn session_time<'js>(session: Object<'js>, field: native::SessionTime) -> Result<Value<'js>> {
    call::<()>(&session, "_assertActive", ())?;
    let time = native::session_state(session.ctx(), session.get("_handle")?, field)?;
    if matches!(field, native::SessionTime::Operation) && time.is_undefined() {
        return session.get("_untypedOperationTime");
    }
    Ok(time)
}

fn advance<'js>(session: Object<'js>, Rest(args): Rest<Value<'js>>, field: native::SessionTime) -> Result<()> {
    let ctx = session.ctx();
    call::<()>(&session, "_assertActive", ())?;
    let time = argument(ctx, &args, 0);
    if matches!(field, native::SessionTime::Operation) {
        let previous: Value = session.get("_untypedOperationTime")?;
        let advanced =
            native::session_advance(ctx, session.get("_handle")?, field, &time, crate::js::nullish(&previous))?;
        let local = if advanced { Value::new_undefined(ctx.clone()) } else { time };
        session.set("_untypedOperationTime", local)
    } else {
        native::session_advance(ctx, session.get("_handle")?, field, &time, false).map(drop)
    }
}

pub fn register<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let internals = msh(ctx);
    let proto = Object::new(ctx.clone())?;

    proto.prop(
        crate::js::ShellSymbol::Printable.get(ctx)?,
        Property::from(Function::new(ctx.clone(), |This(session): This<Object<'js>>| session.get::<_, Value>("id"))?)
            .writable()
            .configurable(),
    )?;
    let methods = Object::new(ctx.clone())?;

    crate::js::methods! { &proto, methods;
        "_assertActive"(0) => assert_active;
        "getDatabase"(1) => get_database, "Returns a database whose operations run inside this session.";
        "bulkWrite"(1) => crate::mongo::bulk::session_bulk_write, "Runs write operations across several collections within this session (MongoDB 8.0+).";
        "advanceOperationTime"(1) => |This(session), args| advance(session, args, native::SessionTime::Operation), "Moves the operation time of the session forward.";
        "advanceClusterTime"(1) => |This(session), args| advance(session, args, native::SessionTime::Cluster), "Moves the cluster time of the session forward.";
        "endSession"(0) => end_session, "Ends the session, aborting a transaction that is still open.";
        "hasEnded"(0) => |This(session): This<Object<'js>>| session.get::<_, Value>("_ended"), "Returns true once the session has ended.";
        "getClusterTime"(0) => |This(session)| session_time(session, native::SessionTime::Cluster), "Returns the latest cluster time seen by the session.";
        "getOperationTime"(0) => |This(session)| session_time(session, native::SessionTime::Operation), "Returns the time of the last acknowledged operation in the session.";
        "getOptions"(0) => |This(session): This<Object<'js>>| session.get::<_, Value>("_options"), "Returns the options the session was started with.";
        "startTransaction"(1) => transaction::start, "Starts a multi-document transaction in the session.";
        "commitTransaction"(0) => |This(session)| transaction::finish(session, native::TransactionAction::Commit), "Commits the open transaction.";
        "abortTransaction"(0) => |This(session)| transaction::finish(session, native::TransactionAction::Abort), "Rolls the open transaction back.";
        "withTransaction"(2) => transaction::with_transaction, "Runs a function in a transaction, retrying on transient errors.";
    }
    let ctor =
        Constructor::new_prototype(ctx, proto, new_session)?.into_inner().with_name("Session")?.with_length(2)?;
    let spec = Object::new(ctx.clone())?;
    spec.set("type", "Session")?;
    spec.set("help", "The Session Class. Represents a server session")?;
    spec.set("prefix", "Session")?;
    let docs: Object = internals.get("docs")?;
    spec.set("docs", format!("{}/js-session", docs.get::<_, String>("manual")?))?;
    spec.set("methods", methods)?;
    help::describe_class(ctx.clone(), ctor.clone().into_inner(), spec)?;
    internals.set("Session", ctor)
}
