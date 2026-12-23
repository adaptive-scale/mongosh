//! Buffer one driver batch at a time for shell cursor iteration.

use std::cell::{Cell, RefCell};

use rquickjs::{
    class::{JsClass, Readable, Trace, Tracer},
    Array, CatchResultExt, Class, Constructor, Ctx, JsLifetime, Object, Result, Value,
};

use super::{
    call,
    request::{driver_options, CursorCommand, Source},
    truthy, Lifecycle,
};
use crate::{bson_bindings, command::Execution, native};

/// The documents received from the server and how far they have been read.
struct Buffer<'js> {
    documents: Array<'js>,
    position: usize,
}

impl<'js> Buffer<'js> {
    fn new(documents: Array<'js>) -> Self {
        Self { documents, position: 0 }
    }

    fn len(&self) -> usize {
        self.documents.len().saturating_sub(self.position)
    }
}

/// The driver side of a shell cursor. It owns the driver handle for as long as
/// the shell cursor is reachable.
///
/// Reading a reply can run user code that uses the same cursor again, so no
/// field stays borrowed while JavaScript runs.
pub(super) struct BatchCursor<'js> {
    mongo: Object<'js>,
    database: Value<'js>,
    options: Object<'js>,
    /// The request, until the cursor opens.
    command: RefCell<Option<CursorCommand<'js>>>,
    state: Cell<Lifecycle>,
    buffer: RefCell<Buffer<'js>>,
    resume_token: RefCell<Value<'js>>,
    /// The token that follows the last document in the buffer.
    post_batch_token: RefCell<Value<'js>>,
}

pub(super) type Batch<'js> = Class<'js, BatchCursor<'js>>;

impl Drop for BatchCursor<'_> {
    fn drop(&mut self) {
        if let Some(handle) = self.state.get().handle() {
            native::cursor_close(handle);
        }
    }
}

// SAFETY: the stored JS values belong to the cursor's context and are all traced.
unsafe impl<'js> JsLifetime<'js> for BatchCursor<'js> {
    type Changed<'to> = BatchCursor<'to>;
}

impl<'js> Trace<'js> for BatchCursor<'js> {
    fn trace<'a>(&self, tracer: Tracer<'a, 'js>) {
        self.mongo.trace(tracer);
        self.database.trace(tracer);
        self.options.trace(tracer);
        self.command.borrow().trace(tracer);
        self.buffer.borrow().documents.trace(tracer);
        self.resume_token.borrow().trace(tracer);
        self.post_batch_token.borrow().trace(tracer);
    }
}

impl<'js> JsClass<'js> for BatchCursor<'js> {
    const NAME: &'static str = "BatchCursor";
    type Mutable = Readable;

    fn constructor(_: &Ctx<'js>) -> Result<Option<Constructor<'js>>> {
        Ok(None)
    }
}

pub(super) fn open_batch<'js>(
    owner: &Object<'js>,
    database: Object<'js>,
    options: Object<'js>,
    source: Source<'js>,
) -> Result<Batch<'js>> {
    let name = database.get("_name")?;
    let command = CursorCommand::new(owner, database, source)?;
    let batch = BatchCursor::new(owner.get("_mongo")?, name, options, Some(command))?;
    Class::instance(owner.ctx().clone(), batch)
}

#[derive(PartialEq, Eq)]
pub(super) enum Availability {
    Buffered,
    EmptyBatch,
    End,
}

impl<'js> BatchCursor<'js> {
    fn new(
        mongo: Object<'js>,
        database: Value<'js>,
        options: Object<'js>,
        command: Option<CursorCommand<'js>>,
    ) -> Result<Self> {
        let ctx = options.ctx().clone();
        let undefined = Value::new_undefined(ctx.clone());
        Ok(Self {
            mongo,
            database,
            options,
            command: RefCell::new(command),
            state: Cell::new(Lifecycle::Unopened),
            buffer: RefCell::new(Buffer::new(Array::new(ctx)?)),
            resume_token: RefCell::new(undefined.clone()),
            post_batch_token: RefCell::new(undefined),
        })
    }

    fn ctx(&self) -> &Ctx<'js> {
        self.options.ctx()
    }

    pub(super) fn state(&self) -> Lifecycle {
        self.state.get()
    }

    /// How many documents can be read without asking the server.
    pub(super) fn buffered(&self) -> usize {
        self.buffer.borrow().len()
    }

    /// Whether the cursor is closed and all its documents have been read.
    pub(super) fn finished(&self) -> bool {
        self.state().closed() && self.buffered() == 0
    }

    pub(super) fn resume_token(&self) -> Value<'js> {
        self.resume_token.borrow().clone()
    }

    fn discard_buffer(&self) -> Result<()> {
        let empty = Buffer::new(Array::new(self.ctx().clone())?);
        self.buffer.replace(empty);
        Ok(())
    }

    fn take(&self) -> Result<Value<'js>> {
        let (document, last) = {
            let mut buffer = self.buffer.borrow_mut();
            let document: Value = buffer.documents.get(buffer.position)?;
            buffer.position += 1;
            (document, buffer.len() == 0)
        };
        let post_batch = self.post_batch_token.borrow().clone();
        if last {
            self.discard_buffer()?;
            self.post_batch_token.replace(Value::new_undefined(self.ctx().clone()));
        }
        if self.options.get::<_, Option<bool>>("trackResumeToken")? == Some(true) {
            let token = if last && !post_batch.is_undefined() {
                Some(post_batch)
            } else {
                document.as_object().map(|event| event.get::<_, Value>("_id")).transpose()?
            };
            if let Some(token) = token.filter(|token| !token.is_undefined()) {
                self.resume_token.replace(token);
            }
        }
        Ok(document)
    }

    fn accept(&self, reply: Value<'js>) -> Result<()> {
        if let Err(error) = self.accept_reply(reply).catch(self.ctx()) {
            self.finish();
            return Err(error.throw(self.ctx()));
        }
        if let Lifecycle::Fetching(handle) = self.state() {
            self.state.set(Lifecycle::Live(handle));
        }
        Ok(())
    }

    fn accept_reply(&self, reply: Value<'js>) -> Result<()> {
        let ctx = self.ctx();
        let state = self.state();
        let cursor = reply.as_object().map(|reply| reply.get::<_, Option<Object>>("cursor")).transpose()?.flatten();
        let Some(cursor) = cursor else {
            if self.state() == state {
                self.finish();
            }
            return Ok(());
        };
        let first: Value = cursor.get("firstBatch")?;
        let documents = if truthy(&first)? { first } else { cursor.get("nextBatch")? };
        let documents = if truthy(&documents)? { documents } else { Array::new(ctx.clone())?.into_value() };
        let documents: Array = crate::inspect::mark_server(documents, true)?.get()?;
        let id: Value = cursor.get("id")?;
        let token: Value = cursor.get("postBatchResumeToken")?;
        let exhausted = zero_id(ctx, id)?;
        // Reply processing can call JavaScript that closes the cursor.
        if self.state() != state || self.finish_if_client_closed()? {
            return Ok(());
        }
        // A getMore is issued only after the previous batch is exhausted.
        if documents.is_empty() && !token.is_undefined() {
            self.resume_token.replace(token.clone());
        }
        self.buffer.replace(Buffer::new(documents));
        self.post_batch_token.replace(token);
        if exhausted {
            self.finish();
        }
        Ok(())
    }

    /// The server has no more documents. The buffer stays readable.
    fn finish(&self) {
        let state = self.state();
        if !state.killed() {
            self.state.set(Lifecycle::Exhausted);
        }
        if let Some(handle) = state.handle() {
            native::cursor_close(handle);
        }
    }

    fn finish_if_client_closed(&self) -> Result<bool> {
        let Some(handle) = self.state().handle() else { return Ok(false) };
        if native::cursor_client_is_open(handle) {
            return Ok(false);
        }
        self.discard_buffer()?;
        self.state.set(Lifecycle::Killed);
        Ok(true)
    }

    pub(super) fn start(&self) -> Result<()> {
        let ctx = self.ctx();
        self.check_signal()?;
        if self.state().started() {
            return Ok(());
        }
        call::<()>(&self.mongo, "_assertOpen", ())?;
        self.state.set(Lifecycle::Opening);
        let opened = (|| {
            // The lazy request holds the cursor that owns this batch. Release it
            // once opening begins so an abandoned cursor needs no cycle collection.
            let request = self.command.take().expect("a cursor opens once");
            if let Some(reply) = request.explain_batch()? {
                return Ok((None, reply));
            }
            let execution = Execution::for_cursor(self.options.as_value())?;
            let request = request.prepare(&self.mongo, self.database.clone(), execution)?;
            let opened = native::cursor_open(request, driver_options(&self.options)?)?;
            Ok((Some(opened.handle), opened.first_batch.unwrap_or_else(|| Value::new_null(ctx.clone()))))
        })();
        let opening = self.state() == Lifecycle::Opening;
        match opened {
            Ok((handle, reply)) if opening => {
                if let Some(handle) = handle {
                    self.state.set(Lifecycle::Fetching(handle.id()));
                    handle.publish();
                }
                self.accept(reply)
            }
            // A callback closed the cursor while it was opening. Dropping the
            // unpublished handle releases the driver cursor.
            Ok(_) => Ok(()),
            Err(error) => {
                if opening {
                    self.state.set(Lifecycle::Failed);
                }
                Err(error)
            }
        }
    }

    fn check_signal(&self) -> Result<()> {
        let signal: Value = self.options.get("signal")?;
        if let Some(signal) = signal.as_object() {
            if let Some(reason) = crate::scheduler::abort_reason(signal)? {
                let _ = self.close().catch(self.ctx());
                return Err(self.ctx().throw(reason));
            }
        }
        Ok(())
    }

    fn fetch(&self) -> Result<bool> {
        let Lifecycle::Live(handle) = self.state() else { return Ok(false) };
        if self.buffered() != 0 {
            return Ok(true);
        }
        let signal = self.options.get("signal")?;
        // Resolving the signal can call back into the cursor.
        if self.state() != Lifecycle::Live(handle) {
            return Ok(false);
        }
        self.state.set(Lifecycle::Fetching(handle));
        let session_ended = native::cursor_session_ended(handle);
        let result = native::cursor_more(self.ctx(), handle, signal);
        if !matches!(self.state(), Lifecycle::Fetching(_)) {
            // A callback closed the cursor while the driver owned the handle.
            return result.map(|_| false);
        }
        match result {
            Ok(Some(reply)) => self.accept(reply).map(|()| true),
            Ok(None) => {
                self.finish();
                Ok(false)
            }
            Err(error) => {
                // As in the Node driver, a failed read kills the cursor unless its
                // session is gone. Later reads of that cursor just find the end.
                self.state.set(if session_ended { Lifecycle::Failed } else { Lifecycle::Killed });
                native::cursor_close(handle);
                Err(error)
            }
        }
    }

    pub(super) fn read_step(&self) -> Result<Availability> {
        if self.finish_if_client_closed()? {
            return Ok(Availability::End);
        }
        if self.buffered() == 0 && !self.fetch()? {
            return Ok(Availability::End);
        }
        Ok(if self.buffered() == 0 { Availability::EmptyBatch } else { Availability::Buffered })
    }

    pub(super) fn has_next(&self) -> Result<bool> {
        self.start()?;
        loop {
            match self.read_step()? {
                Availability::Buffered => return Ok(true),
                Availability::End => return Ok(false),
                Availability::EmptyBatch => {}
            }
        }
    }

    /// The next document, or null at the end.
    pub(super) fn next(&self) -> Result<Value<'js>> {
        if self.has_next()? {
            self.take()
        } else {
            Ok(Value::new_null(self.ctx().clone()))
        }
    }

    /// The next document that is available now, or null.
    pub(super) fn try_next(&self) -> Result<Value<'js>> {
        self.start()?;
        if self.read_step()? == Availability::Buffered {
            self.take()
        } else {
            Ok(Value::new_null(self.ctx().clone()))
        }
    }

    /// Server exhaustion leaves the final batch readable.
    pub(super) fn close(&self) -> Result<()> {
        let state = self.state();
        self.release(if state.handle().is_some() || state.killed() { Lifecycle::Killed } else { Lifecycle::Exhausted })
    }

    /// Close and make the buffer unreadable, even after the server has released the cursor.
    pub(super) fn kill(&self) -> Result<()> {
        self.release(Lifecycle::Killed)
    }

    fn release(&self, next: Lifecycle) -> Result<()> {
        match self.state.replace(next).handle() {
            Some(handle) => native::cursor_kill(self.ctx(), handle),
            None => Ok(()),
        }
    }
}

fn zero_id<'js>(ctx: &Ctx<'js>, id: Value<'js>) -> Result<bool> {
    if id.is_undefined() || id.is_null() || id.as_number() == Some(0.0) {
        return Ok(true);
    }
    let ctor = bson_bindings::constructor(ctx, "Long")?;
    if call::<bool>(ctor.as_inner().as_inner(), "isLong", (id.clone(),))? {
        return call(&id.get()?, "isZero", ());
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use rquickjs::Function;

    use super::*;
    use crate::engine::Engine;

    fn batch<'js>(ctx: &Ctx<'js>, options: Object<'js>, state: Lifecycle) -> Batch<'js> {
        let mongo = Object::new(ctx.clone()).unwrap();
        let batch = BatchCursor::new(mongo, Value::new_undefined(ctx.clone()), options, None).unwrap();
        batch.state.set(state);
        let batch = Class::instance(ctx.clone(), batch).unwrap();
        ctx.globals().set("batch", batch.clone()).unwrap();
        let close = |ctx: Ctx<'js>| ctx.globals().get::<_, Batch>("batch")?.borrow().close();
        ctx.globals().set("closeBatch", Function::new(ctx.clone(), close)).unwrap();
        batch
    }

    #[test]
    fn closing_during_signal_lookup_keeps_the_cursor_killed() {
        Engine::new().unwrap().context().with(|ctx| {
            let options = ctx.eval("({ get signal() { closeBatch(); } })").unwrap();
            let batch = batch(&ctx, options, Lifecycle::Live(native::CursorId::unregistered()));
            assert!(!batch.borrow().fetch().unwrap());
            assert!(batch.borrow().state().killed());
        });
    }

    #[test]
    fn closing_during_reply_processing_discards_the_in_flight_batch() {
        Engine::new().unwrap().context().with(|ctx| {
            let options = Object::new(ctx.clone()).unwrap();
            let batch = batch(&ctx, options, Lifecycle::Fetching(native::CursorId::unregistered()));
            let reply = ctx
                .eval(
                    "Long.prototype.isZero = function () { closeBatch(); return false; };
                     ({cursor: {id: Long(1), nextBatch: [{ _id: 1 }]}})",
                )
                .unwrap();
            batch.borrow().accept(reply).unwrap();
            assert!(batch.borrow().state().killed());
            assert_eq!(batch.borrow().buffered(), 0);
        });
    }

    #[test]
    fn change_stream_tokens_advance_with_consumed_events() {
        Engine::new().unwrap().context().with(|ctx| {
            let batch = batch(&ctx, ctx.eval("({trackResumeToken: true})").unwrap(), Lifecycle::Unopened);
            let batch = batch.borrow();
            let accept = |reply: &str| batch.accept(ctx.eval(format!("({{cursor: {reply}}})")).unwrap()).unwrap();
            let token = || batch.resume_token().get::<String>().unwrap();
            accept("{id: 1, nextBatch: [], postBatchResumeToken: 'empty'}");
            assert_eq!(token(), "empty");
            accept("{id: 1, nextBatch: [{_id: 'first'}, {_id: 'last'}], postBatchResumeToken: 'end'}");
            assert_eq!(token(), "empty");
            batch.take().unwrap();
            assert_eq!(token(), "first");
            batch.take().unwrap();
            assert_eq!(token(), "end");
            accept("{id: 1, nextBatch: [{_id: 'single'}]}");
            batch.take().unwrap();
            assert_eq!(token(), "single");
        });
    }
}
