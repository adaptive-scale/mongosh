//! MongoDB client sessions and shell transaction callbacks.

use rquickjs::{
    function::{Rest, This},
    Ctx, Error, Object, Result, Value,
};

use crate::{
    class_builder::ClassBuilder,
    classes::ShellClass,
    errors::{self, ErrorClass},
    handles::{Database, Mongo, Session},
    js::{argument, call, constructor_prototype, nullish, pick},
    native,
};

mod transaction;

fn required<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], name: &str) -> Result<Value<'js>> {
    errors::required_first(ctx, args, "Session", name)
}

fn new_session<'js>(
    ctx: Ctx<'js>,
    This(receiver): This<Value<'js>>,
    Rest(args): Rest<Value<'js>>,
) -> Result<Session<'js>> {
    let mongo: Mongo = required(&ctx, &args, "constructor")?.get()?;
    let options = argument(&ctx, &args, 1);
    if options.is_null() {
        return Err(errors::nullish_property(&options, "readConcern"));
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
        return Err(errors::thrown(
            &ctx,
            ErrorClass::MongoInvalidArgumentError,
            "Properties \"causalConsistency\" and \"snapshot\" are mutually exclusive",
        ));
    }
    let prototype = constructor_prototype(&ctx, &receiver)?;
    let started = native::session_start(&ctx, mongo.client(), &opts)?;
    let session = Session::new(&prototype, mongo, opts, started.handle.id())?;
    session.set("id", started.id)?;
    started.handle.publish();
    Ok(session)
}

fn get_database<'js>(This(session): This<Session<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Database<'js>> {
    let ctx = session.ctx();
    let name = argument(ctx, &args, 0);
    errors::validate_argument(&name, &[errors::ArgumentType::String], 0, "Session.getDatabase")?;
    session.database(&name.get::<String>()?)
}

fn end_session(This(session): This<Session<'_>>) {
    let ctx = session.ctx();
    if session.ended() {
        return;
    }
    if session.in_transaction() && matches!(call::<()>(&session, "abortTransaction", ()), Err(Error::Exception)) {
        ctx.catch();
    }
    session.end(native::session_end(session.id()));
}

fn session_time<'js>(session: &Session<'js>, field: native::SessionTime) -> Result<Option<Value<'js>>> {
    let time = native::session_state(session.ctx(), session.active_id()?, field)?;
    if matches!(field, native::SessionTime::Operation) && time.is_undefined() {
        return Ok(session.untyped_operation_time());
    }
    Ok(Some(time))
}

fn advance_operation_time<'js>(This(session): This<Session<'js>>, Rest(args): Rest<Value<'js>>) -> Result<()> {
    let ctx = session.ctx();
    let id = session.active_id()?;
    let time = argument(ctx, &args, 0);
    let replaceable = session.untyped_operation_time().is_none_or(|time| nullish(&time));
    let local = match native::advance_operation_time(ctx, id, &time, replaceable)? {
        native::OperationTimeUpdate::Applied => None,
        native::OperationTimeUpdate::StoreLocally => Some(time),
    };
    session.set_untyped_operation_time(local);
    Ok(())
}

fn advance_cluster_time<'js>(This(session): This<Session<'js>>, Rest(args): Rest<Value<'js>>) -> Result<()> {
    let ctx = session.ctx();
    native::advance_cluster_time(ctx, session.active_id()?, &argument(ctx, &args, 0))
}

pub(crate) fn register<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let mut class = ClassBuilder::new(ctx, ShellClass::Session, "The Session Class. Represents a server session")?
        .manual("js-session");
    Session::reveal(&class.proto)?;
    class.printable(|This(session): This<Session<'js>>| session.get::<_, Value>("id"))?;
    crate::js::methods! { in class;
        "getDatabase"(1) => get_database, "Returns a database whose operations run inside this session.";
        "bulkWrite"(1) => crate::mongo::bulk::session_bulk_write, "Runs write operations across several collections within this session (MongoDB 8.0+).";
        "advanceOperationTime"(1) => advance_operation_time, "Moves the operation time of the session forward.";
        "advanceClusterTime"(1) => advance_cluster_time, "Moves the cluster time of the session forward.";
        "endSession"(0) => end_session, "Ends the session, aborting a transaction that is still open.";
        "hasEnded"(0) => |This(session): This<Session<'js>>| session.ended(), "Returns true once the session has ended.";
        "getClusterTime"(0) => |This(session)| session_time(&session, native::SessionTime::Cluster), "Returns the latest cluster time seen by the session.";
        "getOperationTime"(0) => |This(session)| session_time(&session, native::SessionTime::Operation), "Returns the time of the last acknowledged operation in the session.";
        "getOptions"(0) => |This(session): This<Session<'js>>| session.options().0, "Returns the options the session was started with.";
        "startTransaction"(1) => transaction::start, "Starts a multi-document transaction in the session.";
        "commitTransaction"(0) => |This(session)| transaction::finish(&session, native::TransactionEnd::Commit), "Commits the open transaction.";
        "abortTransaction"(0) => |This(session)| transaction::finish(&session, native::TransactionEnd::Abort), "Rolls the open transaction back.";
        "withTransaction"(2) => transaction::with_transaction, "Runs a function in a transaction, retrying on transient errors.";
    }
    class.finish(2, new_session).map(drop)
}
