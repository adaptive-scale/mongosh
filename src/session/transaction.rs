//! Manual transactions and the shell's withTransaction retry policy.

use std::time::{Duration, Instant};

use rquickjs::{
    function::{Rest, This},
    CatchResultExt, Coerced, Error, Function, Object, Result, ThrowResultExt, Value,
};

use crate::{
    errors,
    js::{argument, call, callback_value},
    native,
};

const RETRY_WINDOW: Duration = Duration::from_secs(120);

fn txn_action<'js>(session: &Object<'js>, action: native::TransactionAction, options: Value<'js>) -> Result<()> {
    native::session_transaction(session.ctx(), session.get("_handle")?, action, &options)
}

pub(super) fn start<'js>(This(session): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<()> {
    let ctx = session.ctx();
    if session.get::<_, Coerced<bool>>("_inTransaction")?.0 {
        return Err(errors::raise(ctx, "MongoTransactionError", ("Transaction already in progress",)));
    }
    if session.get::<_, bool>("_ended")? {
        // The driver session has already been returned to its pool. An empty
        // transaction can still start locally, but database operations remain expired.
        let options: Object = session.get("_options")?;
        if options.get::<_, Option<bool>>("snapshot")? == Some(true) {
            return Err(errors::raise(
                ctx,
                "MongoCompatibilityError",
                ("Transactions are not supported in snapshot sessions",),
            ));
        }
        session.set("_endedTransaction", "started")?;
        return session.set("_inTransaction", true);
    }
    let opts = argument(ctx, &args, 0);
    let opts = if opts.get::<Coerced<bool>>()?.0 { opts } else { Value::new_null(ctx.clone()) };
    txn_action(&session, native::TransactionAction::Start, opts)?;
    session.set("_inTransaction", true)
}

pub(super) fn finish(session: Object<'_>, operation: native::TransactionAction) -> Result<()> {
    let ctx = session.ctx();
    if session.get::<_, bool>("_ended")? {
        return finish_ended(&session, operation);
    }
    // The driver retains the committed or aborted state after the transaction
    // stops being active, including when a commit returns a write concern error.
    let result = txn_action(&session, operation, Value::new_null(ctx.clone())).catch(ctx);
    session.set("_inTransaction", false)?;
    result.throw(ctx)
}

fn finish_ended(session: &Object<'_>, operation: native::TransactionAction) -> Result<()> {
    use native::TransactionAction::{Abort, Commit};

    let state: Option<String> = session.get("_endedTransaction")?;
    let outcome = match (state.as_deref(), operation) {
        (Some("started" | "committed"), Commit) => Ok("committed"),
        (Some("started"), Abort) => Ok("aborted"),
        (Some("committed"), Abort) => Err("Cannot call abortTransaction after calling commitTransaction"),
        (Some("aborted"), Commit) => Err("Cannot call commitTransaction after calling abortTransaction"),
        (Some("aborted"), Abort) => Err("Cannot call abortTransaction twice"),
        _ => Err("No transaction started"),
    }
    .map_err(|message| errors::raise(session.ctx(), "MongoTransactionError", (message,)))?;
    session.set("_endedTransaction", outcome)?;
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
    let kind = crate::js::typeof_name(&callback);
    let callback = if callback.is_undefined() {
        return Err(errors::invalid(ctx, "Missing required argument at position 0"));
    } else {
        callback.into_function().ok_or_else(|| {
            errors::invalid(ctx, format!("Argument at position 0 must be of type function, got {kind} instead"))
        })?
    };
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
