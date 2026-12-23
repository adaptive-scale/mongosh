//! Manual transactions and the shell's withTransaction retry policy.

use std::time::{Duration, Instant};

use rquickjs::{
    function::{Rest, This},
    Coerced, Error, Function, Object, Result, Value,
};

use crate::{
    errors::{self, ErrorClass},
    handles::Session,
    js::{argument, assign, call, callback_value, nullish},
    native::{self, EndedTransaction},
};

const RETRY_WINDOW: Duration = Duration::from_secs(120);

pub(super) fn start<'js>(This(session): This<Session<'js>>, Rest(args): Rest<Value<'js>>) -> Result<()> {
    let ctx = session.ctx();
    if session.in_transaction() {
        return Err(errors::thrown(ctx, ErrorClass::MongoTransactionError, "Transaction already in progress"));
    }
    if session.ended() {
        // The driver session has already been returned to its pool. An empty
        // transaction can still start locally, but database operations remain expired.
        if session.options().snapshot()? {
            return Err(errors::thrown(
                ctx,
                ErrorClass::MongoCompatibilityError,
                "Transactions are not supported in snapshot sessions",
            ));
        }
        session.set_ended_transaction(EndedTransaction::Started);
        session.set_in_transaction(true);
        return Ok(());
    }
    let opts = argument(ctx, &args, 0);
    let options = Object::new(ctx.clone())?;
    let options = if opts.is_object() { assign(ctx, (options, opts))? } else { options };
    inherit_options(&session, &options)?;
    native::start_transaction(ctx, session.id(), options.as_value())?;
    session.set_in_transaction(true);
    Ok(())
}

/// Fill in what neither the transaction nor its session sets from the current
/// connection settings. The driver only knows those from the connection string.
fn inherit_options<'js>(session: &Session<'js>, options: &Object<'js>) -> Result<()> {
    let mongo = session.mongo();
    let defaults = session.options().transaction_defaults()?;
    for (key, current) in [
        ("readConcern", mongo.read_concern()),
        ("writeConcern", mongo.write_concern()),
        ("readPreference", mongo.read_preference()),
    ] {
        let explicit: Value = options.get(key)?;
        let empty = explicit.as_object().is_some_and(Object::is_empty);
        if empty {
            options.remove(key)?;
        }
        let inherited = defaults.as_ref().map(|defaults| defaults.get::<_, Value>(key)).transpose()?;
        if (empty || nullish(&explicit)) && inherited.is_none_or(|value| nullish(&value)) {
            if let Some(current) = current {
                options.set(key, current)?;
            }
        }
    }
    Ok(())
}

pub(super) fn finish(session: &Session<'_>, operation: native::TransactionEnd) -> Result<()> {
    if session.ended() {
        return finish_ended(session, operation);
    }
    // The driver retains the committed or aborted state after the transaction
    // stops being active, including when a commit returns a write concern error.
    let result = native::finish_transaction(session.ctx(), session.id(), operation);
    session.set_in_transaction(false);
    result
}

fn finish_ended(session: &Session<'_>, operation: native::TransactionEnd) -> Result<()> {
    use native::TransactionEnd::{Abort, Commit};
    use EndedTransaction::{Aborted, Committed, Started};

    let outcome = match (session.ended_transaction(), operation) {
        (Some(Started | Committed), Commit) => Ok(Committed),
        (Some(Started), Abort) => Ok(Aborted),
        (Some(Committed), Abort) => Err("Cannot call abortTransaction after calling commitTransaction"),
        (Some(Aborted), Commit) => Err("Cannot call commitTransaction after calling abortTransaction"),
        (Some(Aborted), Abort) => Err("Cannot call abortTransaction twice"),
        (None, _) => Err("No transaction started"),
    }
    .map_err(|message| errors::thrown(session.ctx(), ErrorClass::MongoTransactionError, message))?;
    session.set_ended_transaction(outcome);
    session.set_in_transaction(false);
    Ok(())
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
    session: Session<'js>,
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
        if self.session.in_transaction() {
            call::<()>(&self.session, "abortTransaction", ())?;
        }
        let ctx = self.session.ctx();
        let driver_error = errors::is_instance(&error, ErrorClass::MongoError)?;
        if driver_error && Instant::now() < self.deadline && has_label(&error, "TransientTransactionError")? {
            Ok(())
        } else {
            Err(ctx.throw(error))
        }
    }

    fn commit(&self) -> Result<CommitOutcome> {
        if !self.session.in_transaction() {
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
    This(session): This<Session<'js>>,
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
    use rquickjs::{function::This, Function};

    use crate::{engine::Engine, handles::Session, shell::evaluate::eval_user};

    #[test]
    fn commit_retry_distinguishes_the_callback_from_the_commit() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            let globals = ctx.globals();
            globals.set("sample", Function::new(ctx.clone(), |ctx| Session::sample(&ctx))).unwrap();
            let set_active = |This(session): This<Session>, active| session.set_in_transaction(active);
            globals.set("setActive", Function::new(ctx.clone(), set_active)).unwrap();
            let result = eval_user(
                &ctx,
                r"
                function run(code, labels) {
                    const log = [];
                    let attempted = 0;
                    const session = Object.assign(sample(), {
                        startTransaction() { setActive.call(this, true); log.push('start'); },
                        commitTransaction() {
                            log.push('commit');
                            setActive.call(this, false);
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
                    });
                    try {
                        log.push(session.withTransaction(async s => {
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
                ",
                "<transaction retry test>",
            ).unwrap();
            assert_eq!(
                result.get::<String>().unwrap(),
                "start,callback,commit,UnknownTransactionCommitResult,commit,same|start,callback,commit,UnknownTransactionCommitResult,TransientTransactionError,start,callback,commit,same|start,callback,commit,error 50"
            );
        });
    }
}
