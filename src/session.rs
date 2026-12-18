//! MongoDB client sessions and shell transaction callbacks.

use std::time::{Duration, Instant};

use rquickjs::{
    function::{FuncArg, Rest, This},
    object::Property,
    Array, Coerced, Constructor, Ctx, Error, Exception, Function, Object, Promise, Result, Symbol, Value,
};

use crate::js::{argument, call, callback_value, object, pick};
use crate::{engine::msh, errors, help, native};

const RETRY_WINDOW: Duration = Duration::from_secs(120);

fn thrown(ctx: &Ctx<'_>, class: &str, message: impl Into<String>) -> Error {
    let message = message.into();
    let error = if class == "MongoshInvalidInputError" {
        errors::construct(ctx, class, (message, "COMMON-10001"))
    } else {
        errors::construct(ctx, class, (message,))
    };
    match error {
        Ok(error) => ctx.throw(error.into_value()),
        Err(error) => error,
    }
}

fn required<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], name: &str) -> Result<Value<'js>> {
    let value = argument(ctx, args, 0);
    if value.is_undefined() {
        return Err(thrown(
            ctx,
            "MongoshInvalidInputError",
            format!("Missing required argument at position 0 (Session.{name})"),
        ));
    }
    Ok(value)
}

fn new_session<'js>(
    ctx: Ctx<'js>,
    This(receiver): This<Value<'js>>,
    Rest(args): Rest<Value<'js>>,
) -> Result<Object<'js>> {
    let mongo: Object = required(&ctx, &args, "constructor")?.get()?;
    let options = argument(&ctx, &args, 1);
    let opts = pick(&ctx, options.clone(), &["causalConsistency", "snapshot", "defaultTransactionOptions"])?;
    let started = native::session_start(&ctx, mongo.get("_clientId")?, &opts)?;
    let session = Object::new(ctx.clone())?;
    // The constructor records the session on the client, so install the
    // prototype before publishing it through the client's session list.
    let proto: Object = receiver
        .as_function()
        .ok_or_else(|| rquickjs::Exception::throw_type(&ctx, "class constructors must be invoked with 'new'"))?
        .get("prototype")?;
    session.set_prototype(Some(&proto))?;
    session.prop("_mongo", Property::from(mongo.clone()).writable().configurable())?;
    session.prop("_options", Property::from(options).writable().configurable())?;
    session.prop("_handle", Property::from(started.handle).writable().configurable())?;
    session.prop("_ended", Property::from(false).writable().configurable())?;
    session.prop("_inTransaction", Property::from(false).writable().configurable())?;
    session.prop("_databases", Property::from(Object::new_proto(ctx.clone(), None)?).writable().configurable())?;
    session.set("id", started.id)?;
    let sessions: Array = mongo.get("_sessions")?;
    sessions.set(sessions.len(), session.clone())?;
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
        let kind = if name.is_number() {
            "number"
        } else if name.is_function() {
            "function"
        } else if name.is_object() || name.is_null() {
            "object"
        } else if name.is_bool() {
            "boolean"
        } else if name.is_big_int() {
            "bigint"
        } else {
            name.type_name()
        };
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
    let cached: Object = session.get("_databases")?;
    let name = name.to_string()?;
    if !cached.contains_key(name.as_str())? {
        let ctor: Constructor = internals.get("Database")?;
        let db: Object = ctor.construct((session.get::<_, Value>("_mongo")?, name.as_str(), session))?;
        cached.set(name.as_str(), db)?;
    }
    cached.get(name)
}

fn end_session(This(session): This<Object<'_>>) -> Result<()> {
    let ctx = session.ctx();
    if session.get::<_, Coerced<bool>>("_ended")?.0 {
        return Ok(());
    }
    if session.get::<_, Coerced<bool>>("_inTransaction")?.0 {
        if matches!(call::<()>(&session, "abortTransaction", ()), Err(Error::Exception)) {
            let _ = ctx.catch();
        }
    }
    native::session_end(session.get("_handle")?);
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
    native::session_state(session.ctx(), session.get("_handle")?, field)
}

fn advance<'js>(session: Object<'js>, Rest(args): Rest<Value<'js>>, cluster: bool) -> Result<()> {
    let ctx = session.ctx();
    call::<()>(&session, "_assertActive", ())?;
    let time = argument(ctx, &args, 0);
    let null = Value::new_null(ctx.clone());
    let (cluster_time, operation_time) = if cluster { (&time, &null) } else { (&null, &time) };
    native::session_advance(ctx, session.get("_handle")?, cluster_time, operation_time)
}

fn txn_action<'js>(session: &Object<'js>, action: native::TransactionAction, options: Value<'js>) -> Result<()> {
    native::session_transaction(session.ctx(), session.get("_handle")?, action, &options)
}

fn start_transaction<'js>(This(session): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<()> {
    let ctx = session.ctx();
    call::<()>(&session, "_assertActive", ())?;
    if session.get::<_, Coerced<bool>>("_inTransaction")?.0 {
        return Err(thrown(ctx, "MongoTransactionError", "Transaction already in progress"));
    }
    let opts = argument(ctx, &args, 0);
    let opts = if opts.get::<Coerced<bool>>()?.0 { opts } else { Value::new_null(ctx.clone()) };
    txn_action(&session, native::TransactionAction::Start, opts)?;
    session.set("_inTransaction", true)
}

fn finish_transaction(session: Object<'_>, operation: native::TransactionAction) -> Result<()> {
    let ctx = session.ctx();
    call::<()>(&session, "_assertActive", ())?;
    if !session.get::<_, Coerced<bool>>("_inTransaction")?.0 {
        return Err(thrown(ctx, "MongoTransactionError", "No transaction started"));
    }
    let result = txn_action(&session, operation, Value::new_null(ctx.clone()));
    let exception = matches!(result, Err(Error::Exception)).then(|| ctx.catch());
    session.set("_inTransaction", false)?;
    match exception {
        Some(exception) => Err(ctx.throw(exception)),
        None => result.map(|_| ()),
    }
}

fn has_label(error: &Value<'_>, label: &str) -> Result<bool> {
    if let Some(error) = error.as_object() {
        if let Some(method) = error.get::<_, Value>("hasErrorLabel")?.into_function() {
            return Ok(method.call::<_, Coerced<bool>>((This(error.clone()), label))?.0);
        }
    }
    Ok(false)
}

struct Transaction<'js> {
    session: Object<'js>,
    callback: Value<'js>,
    options: Value<'js>,
    deadline: Instant,
}

impl<'js> Transaction<'js> {
    fn run(&self) -> Result<Value<'js>> {
        let ctx = self.session.ctx();
        loop {
            call::<()>(&self.session, "startTransaction", (self.options.clone(),))?;
            let result = self
                .callback
                .as_function()
                .ok_or_else(|| Exception::throw_type(ctx, "fn is not a function"))
                .and_then(|callback| callback.call((self.session.clone(),)))
                .and_then(callback_value);
            let result = match result {
                Ok(result) => result,
                Err(Error::Exception) => {
                    self.on_rejection(ctx.catch())?;
                    continue;
                }
                Err(error) => return Err(error),
            };
            if let Some(promise) = result.as_promise() {
                return self.await_callback(promise.clone());
            }
            if self.commit()? {
                return Ok(result);
            }
        }
    }

    /// Abort a failed callback. Return successfully only if it can be retried.
    fn on_rejection(&self, error: Value<'js>) -> Result<()> {
        if self.session.get::<_, bool>("_inTransaction")? {
            call::<()>(&self.session, "abortTransaction", ())?;
        }
        if Instant::now() < self.deadline && has_label(&error, "TransientTransactionError")? {
            Ok(())
        } else {
            Err(self.session.ctx().throw(error))
        }
    }

    /// Return false when the server requires retrying the whole transaction.
    fn commit(&self) -> Result<bool> {
        if !self.session.get::<_, bool>("_inTransaction")? {
            return Ok(true);
        }
        let ctx = self.session.ctx();
        loop {
            match call::<()>(&self.session, "commitTransaction", ()) {
                Ok(()) => return Ok(true),
                Err(Error::Exception) => {
                    let error = ctx.catch();
                    if Instant::now() < self.deadline {
                        if has_label(&error, "UnknownTransactionCommitResult")? {
                            self.session.set("_inTransaction", true)?;
                            continue;
                        }
                        if has_label(&error, "TransientTransactionError")? {
                            return Ok(false);
                        }
                    }
                    return Err(ctx.throw(error));
                }
                Err(error) => return Err(error),
            }
        }
    }

    fn await_callback(&self, promise: Promise<'js>) -> Result<Value<'js>> {
        let ctx = self.session.ctx();
        // Keep QuickJS values in traced properties of the continuation. The
        // Rust callback captures only a monotonic deadline.
        let state = object!(ctx; "session" => self.session.clone(), "callback" => self.callback.clone(),
            "options" => self.options.clone());
        let deadline = self.deadline;
        let fulfilled = Function::new(ctx.clone(), move |FuncArg(function), value| {
            let transaction = Self::resume(function, deadline)?;
            if transaction.commit()? {
                Ok(value)
            } else {
                transaction.run()
            }
        })?;
        let rejected = Function::new(ctx.clone(), move |FuncArg(function), error| {
            let transaction = Self::resume(function, deadline)?;
            transaction.on_rejection(error)?;
            transaction.run()
        })?;
        fulfilled.prop("state", Property::from(state.clone()))?;
        rejected.prop("state", Property::from(state))?;
        promise.then()?.call((This(promise), fulfilled, rejected))
    }

    fn resume(function: Function<'js>, deadline: Instant) -> Result<Self> {
        let state: Object = function.get("state")?;
        Ok(Self {
            session: state.get("session")?,
            callback: state.get("callback")?,
            options: state.get("options")?,
            deadline,
        })
    }
}

fn with_transaction<'js>(This(session): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = session.ctx();
    Transaction {
        callback: required(ctx, &args, "withTransaction")?,
        options: argument(ctx, &args, 1),
        deadline: Instant::now() + RETRY_WINDOW,
        session,
    }
    .run()
}

pub fn register<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let internals = msh(ctx);
    let proto = Object::new(ctx.clone())?;
    let symbols: Object = internals.get("symbols")?;
    proto.prop(
        symbols.get::<_, Symbol>("asPrintable")?,
        Property::from(Function::new(ctx.clone(), |This(session): This<Object<'js>>| session.get::<_, Value>("id"))?)
            .writable()
            .configurable(),
    )?;
    let methods = Object::new(ctx.clone())?;
    macro_rules! def {
        ($($name:literal($length:literal) => $func:expr $(, $description:literal)?;)+) => {
            $(
                proto.prop($name, Property::from(Function::new(ctx.clone(), $func)?.with_name($name)?.with_length($length)?)
                    .writable().configurable())?;
                $(methods.set($name, $description)?;)?
            )+
        };
    }
    def! {
        "_assertActive"(0) => assert_active;
        "getDatabase"(1) => get_database, "Returns a database whose operations run inside this session.";
        "advanceOperationTime"(1) => |This(session), args| advance(session, args, false), "Moves the operation time of the session forward.";
        "advanceClusterTime"(1) => |This(session), args| advance(session, args, true), "Moves the cluster time of the session forward.";
        "endSession"(0) => end_session, "Ends the session, aborting a transaction that is still open.";
        "hasEnded"(0) => |This(session): This<Object<'js>>| session.get::<_, Value>("_ended"), "Returns true once the session has ended.";
        "getClusterTime"(0) => |This(session)| session_time(session, native::SessionTime::Cluster), "Returns the latest cluster time seen by the session.";
        "getOperationTime"(0) => |This(session)| session_time(session, native::SessionTime::Operation), "Returns the time of the last acknowledged operation in the session.";
        "getOptions"(0) => |This(session): This<Object<'js>>| session.get::<_, Value>("_options"), "Returns the options the session was started with.";
        "startTransaction"(1) => start_transaction, "Starts a multi-document transaction in the session.";
        "commitTransaction"(0) => |This(session)| finish_transaction(session, native::TransactionAction::Commit), "Commits the open transaction.";
        "abortTransaction"(0) => |This(session)| finish_transaction(session, native::TransactionAction::Abort), "Rolls the open transaction back.";
        "withTransaction"(2) => with_transaction, "Runs a function in a transaction, retrying on transient errors.";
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
