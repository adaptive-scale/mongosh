//! Manual transactions and the shell's withTransaction retry policy.

use crate::errors::ErrorClass;
use std::time::{Duration, Instant};

use rquickjs::{
    function::{Rest, This},
    CatchResultExt, Coerced, Error, Function, Object, Result, ThrowResultExt, Value,
};

use crate::{
    errors,
    js::{argument, assign, call, callback_value, nullish},
    native,
};

const RETRY_WINDOW: Duration = Duration::from_secs(120);
pub(super) const ENDED_TRANSACTION_FIELD: &str = "_endedTransaction";

#[derive(Clone, Copy)]
enum EndedTransaction {
    Started,
    Committed,
    Aborted,
}

impl EndedTransaction {
    fn read(session: &Object<'_>) -> Result<Option<Self>> {
        let value: Option<String> = session.get(ENDED_TRANSACTION_FIELD)?;
        Ok(match value.as_deref() {
            Some("started") => Some(Self::Started),
            Some("committed") => Some(Self::Committed),
            Some("aborted") => Some(Self::Aborted),
            _ => None,
        })
    }

    fn save(self, session: &Object<'_>) -> Result<()> {
        let value = match self {
            Self::Started => "started",
            Self::Committed => "committed",
            Self::Aborted => "aborted",
        };
        session.set(ENDED_TRANSACTION_FIELD, value)
    }
}

pub(super) fn start<'js>(This(session): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<()> {
    let ctx = session.ctx();
    if session.get::<_, Coerced<bool>>("_inTransaction")?.0 {
        return Err(errors::thrown(ctx, ErrorClass::MongoTransactionError, "Transaction already in progress"));
    }
    if session.get::<_, bool>("_ended")? {
        // The driver session has already been returned to its pool. An empty
        // transaction can still start locally, but database operations remain expired.
        let options: Object = session.get("_options")?;
        if options.get::<_, Option<bool>>("snapshot")? == Some(true) {
            return Err(errors::thrown(
                ctx,
                ErrorClass::MongoCompatibilityError,
                "Transactions are not supported in snapshot sessions",
            ));
        }
        EndedTransaction::Started.save(&session)?;
        return session.set("_inTransaction", true);
    }
    let opts = argument(ctx, &args, 0);
    let options = Object::new(ctx.clone())?;
    let options = if opts.is_object() { assign(ctx, (options, opts))? } else { options };
    inherit_options(&session, &options)?;
    native::start_transaction(ctx, session.get("_handle")?, options.as_value())?;
    session.set("_inTransaction", true)
}

/// Fill in what neither the transaction nor its session sets from the current
/// connection settings. The driver only knows those from the connection string.
fn inherit_options<'js>(session: &Object<'js>, options: &Object<'js>) -> Result<()> {
    let mongo: Object = session.get("_mongo")?;
    let defaults: Option<Object> = session.get::<_, Object>("_options")?.get("defaultTransactionOptions")?;
    for (key, setting) in
        [("readConcern", "_readConcern"), ("writeConcern", "_writeConcern"), ("readPreference", "_readPref")]
    {
        let explicit: Value = options.get(key)?;
        let empty = explicit.as_object().is_some_and(|value| value.is_empty());
        if empty {
            options.remove(key)?;
        }
        let inherited = defaults.as_ref().map(|defaults| defaults.get::<_, Value>(key)).transpose()?;
        if (empty || nullish(&explicit)) && inherited.is_none_or(|value| nullish(&value)) {
            let current: Value = mongo.get(setting)?;
            if !nullish(&current) {
                options.set(key, current)?;
            }
        }
    }
    Ok(())
}

pub(super) fn finish(session: Object<'_>, operation: native::TransactionEnd) -> Result<()> {
    let ctx = session.ctx();
    if session.get::<_, bool>("_ended")? {
        return finish_ended(&session, operation);
    }
    // The driver retains the committed or aborted state after the transaction
    // stops being active, including when a commit returns a write concern error.
    let result =
        session.get("_handle").and_then(|handle| native::finish_transaction(ctx, handle, operation)).catch(ctx);
    session.set("_inTransaction", false)?;
    result.throw(ctx)
}

fn finish_ended(session: &Object<'_>, operation: native::TransactionEnd) -> Result<()> {
    use native::TransactionEnd::{Abort, Commit};
    use EndedTransaction::{Aborted, Committed, Started};

    let outcome = match (EndedTransaction::read(session)?, operation) {
        (Some(Started | Committed), Commit) => Ok(Committed),
        (Some(Started), Abort) => Ok(Aborted),
        (Some(Committed), Abort) => Err("Cannot call abortTransaction after calling commitTransaction"),
        (Some(Aborted), Commit) => Err("Cannot call commitTransaction after calling abortTransaction"),
        (Some(Aborted), Abort) => Err("Cannot call abortTransaction twice"),
        (None, _) => Err("No transaction started"),
    }
    .map_err(|message| errors::thrown(session.ctx(), ErrorClass::MongoTransactionError, message))?;
    outcome.save(session)?;
    session.set("_inTransaction", false)
}

fn has_label(error: &Value<'_>, label: &str) -> Result<bool> {
    if let Some(error) = error.as_object() {
        if let Some(method) = error.get::<_, Value>("hasErrorLabel")?.into_function() {
            return Ok(method.call::<_, Coerced<bool>>((This(error.clone()), label))?.0);
        }
    }
    Ok(false)
}

enum CommitOutcome {
    Complete,
    RetryTransaction,
}

enum CommitError {
    RetryCommit,
    RetryTransaction,
    Surface,
}

struct Transaction<'js> {
    session: Object<'js>,
    callback: Function<'js>,
    options: Value<'js>,
    deadline: Instant,
}

impl<'js> Transaction<'js> {
    fn run(&self) -> Result<Value<'js>> {
        let ctx = self.session.ctx();
        loop {
            call::<()>(&self.session, "startTransaction", (self.options.clone(),))?;
            let result = self.callback.call((self.session.clone(),)).and_then(callback_value);
            let result = match result {
                Ok(result) => match result.as_promise() {
                    Some(promise) => crate::scheduler::settle(ctx, promise),
                    None => Ok(result),
                },
                Err(Error::Exception) => Err(ctx.catch()),
                Err(error) => return Err(error),
            };
            let result = match result {
                Ok(value) => value,
                Err(error) => {
                    self.on_rejection(error)?;
                    continue;
                }
            };
            match self.commit()? {
                CommitOutcome::Complete => return Ok(result),
                CommitOutcome::RetryTransaction => {}
            }
        }
    }

    /// Abort a failed callback. Return successfully only if it can be retried.
    fn on_rejection(&self, error: Value<'js>) -> Result<()> {
        if self.session.get::<_, bool>("_inTransaction")? {
            call::<()>(&self.session, "abortTransaction", ())?;
        }
        let ctx = self.session.ctx();
        let classes: Object = crate::engine::msh(ctx).get("errors")?;
        let mongo_error: Object = classes.get("MongoError")?;
        let driver_error = error.as_object().is_some_and(|error| error.is_instance_of(mongo_error));
        if driver_error && Instant::now() < self.deadline && has_label(&error, "TransientTransactionError")? {
            Ok(())
        } else {
            Err(ctx.throw(error))
        }
    }

    fn commit(&self) -> Result<CommitOutcome> {
        if !self.session.get::<_, bool>("_inTransaction")? {
            return Ok(CommitOutcome::Complete);
        }
        let ctx = self.session.ctx();
        loop {
            let error = match call::<()>(&self.session, "commitTransaction", ()) {
                Ok(()) => return Ok(CommitOutcome::Complete),
                Err(Error::Exception) => ctx.catch(),
                Err(error) => return Err(error),
            };
            match self.commit_error(&error)? {
                CommitError::RetryCommit => {}
                CommitError::RetryTransaction => return Ok(CommitOutcome::RetryTransaction),
                CommitError::Surface => return Err(ctx.throw(error)),
            }
        }
    }

    fn commit_error(&self, error: &Value<'js>) -> Result<CommitError> {
        if Instant::now() >= self.deadline {
            return Ok(CommitError::Surface);
        }
        let code = error.as_object().map(|error| error.get::<_, Value>("code")).transpose()?;
        if code.and_then(|code| code.as_number()) == Some(50.0) {
            return Ok(CommitError::Surface);
        }
        if has_label(error, "UnknownTransactionCommitResult")? {
            Ok(CommitError::RetryCommit)
        } else if has_label(error, "TransientTransactionError")? {
            Ok(CommitError::RetryTransaction)
        } else {
            Ok(CommitError::Surface)
        }
    }
}

pub(super) fn with_transaction<'js>(
    This(session): This<Object<'js>>,
    Rest(args): Rest<Value<'js>>,
) -> Result<Value<'js>> {
    let ctx = session.ctx();
    let callback = argument(ctx, &args, 0);
    errors::validate_argument(&callback, &[errors::ArgumentType::Function], 0, "")?;
    let callback: Function = callback.get()?;
    Transaction { callback, options: argument(ctx, &args, 1), deadline: Instant::now() + RETRY_WINDOW, session }.run()
}

#[cfg(test)]
mod tests {
    use crate::engine::{eval_user, Engine};

    #[test]
    fn commit_retry_distinguishes_the_callback_from_the_commit() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            let result = eval_user(
                &ctx,
                r#"
                const withTransaction = __msh.Session.prototype.withTransaction;
                function run(code, labels) {
                    const log = [];
                    let attempted = 0;
                    const session = {
                        startTransaction() { this._inTransaction = true; log.push('start'); },
                        commitTransaction() {
                            log.push('commit');
                            this._inTransaction = false;
                            if (++attempted === 1) {
                                throw {
                                    code,
                                    hasErrorLabel(label) {
                                        log.push(label);
                                        return labels.includes(label);
                                    }
                                };
                            }
                        },
                    };
                    try {
                        log.push(withTransaction.call(session, async s => {
                            log.push('callback');
                            return s === session ? 'same' : 'different';
                        }));
                    } catch (error) {
                        log.push('error ' + error.code);
                    }
                    return log.join(',');
                }
                [
                    run(91, ['UnknownTransactionCommitResult', 'TransientTransactionError']),
                    run(112, ['TransientTransactionError']),
                    run(50, ['UnknownTransactionCommitResult']),
                ].join('|')
                "#,
                "<transaction retry test>",
            ).unwrap();
            assert_eq!(
                result.get::<String>().unwrap(),
                "start,callback,commit,UnknownTransactionCommitResult,commit,same|start,callback,commit,UnknownTransactionCommitResult,TransientTransactionError,start,callback,commit,same|start,callback,commit,error 50"
            );
        });
    }
}
