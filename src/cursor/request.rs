//! A lazy cursor command. JavaScript options are decoded at the cursor boundary.

use std::time::Duration;

use mongodb::options::CursorType;
use rquickjs::{
    class::{JsClass, Readable, Trace, Tracer},
    Constructor, Ctx, JsLifetime, Object, Result, Value,
};

use crate::{
    command::{self, session_of, Execution, Operation},
    handles::{Database, Mongo},
    js::{
        call, nullish,
        number::{to_u32, to_u64},
    },
    native,
};

#[derive(Clone)]
pub(super) enum Source<'js> {
    Find { read_preference: Value<'js>, explain: Option<Value<'js>> },
    Aggregate { write_stage: bool, read_preference: Option<Value<'js>> },
    Command(Value<'js>),
    ChangeStream(Value<'js>),
}

#[derive(Clone)]
pub(super) struct CursorCommand<'js> {
    owner: Object<'js>,
    database: Database<'js>,
    source: Source<'js>,
    session_id: Option<native::SessionId>,
}

// SAFETY: the stored JS values belong to the batch's context and are all traced.
unsafe impl<'js> JsLifetime<'js> for CursorCommand<'js> {
    type Changed<'to> = CursorCommand<'to>;
}

impl<'js> Trace<'js> for CursorCommand<'js> {
    fn trace<'a>(&self, tracer: Tracer<'a, 'js>) {
        self.owner.trace(tracer);
        self.database.trace(tracer);
        match &self.source {
            Source::Find { read_preference, explain } => {
                read_preference.trace(tracer);
                explain.trace(tracer);
            }
            Source::Command(value) | Source::ChangeStream(value) => value.trace(tracer),
            Source::Aggregate { read_preference, .. } => read_preference.trace(tracer),
        }
    }
}

impl<'js> JsClass<'js> for CursorCommand<'js> {
    const NAME: &'static str = "CursorCommand";
    type Mutable = Readable;

    fn constructor(_: &Ctx<'js>) -> Result<Option<Constructor<'js>>> {
        Ok(None)
    }
}

impl<'js> CursorCommand<'js> {
    pub(super) fn new(owner: &Object<'js>, database: Database<'js>, source: Source<'js>) -> Result<Self> {
        let session_id = session_of(&database)?.id;
        Ok(Self { owner: owner.clone(), database, source, session_id })
    }

    pub(super) fn explain_batch(&self) -> Result<Option<Value<'js>>> {
        let Source::Find { explain: Some(verbosity), .. } = &self.source else { return Ok(None) };
        let ctx = self.owner.ctx();
        let plan: Value = call(&self.owner, "explain", (verbosity.clone(),))?;
        let docs = rquickjs::Array::new(ctx.clone())?;
        docs.set(0, plan)?;
        use crate::js::object;
        Ok(Some(object!(ctx; "cursor" => object!(ctx; "id" => 0, "firstBatch" => docs)).into_value()))
    }

    pub(super) fn prepare(self, mongo: &Mongo<'js>, execution: Execution) -> Result<command::Request<'js>> {
        let session = command::Session {
            id: self.session_id,
            in_transaction: matches!(self.source, Source::Find { .. } | Source::Aggregate { .. })
                && self.database.session().is_some_and(|session| session.in_transaction()),
        };
        let (operation, document, read_preference) = match self.source {
            Source::Find { read_preference, .. } => {
                (Operation::CursorRead, call(&self.owner, "_command", ())?, Some(read_preference))
            }
            Source::Aggregate { write_stage, read_preference } => {
                let operation = if write_stage { Operation::WriteAggregation } else { Operation::CursorRead };
                (operation, call(&self.owner, "_command", ())?, read_preference)
            }
            Source::Command(document) => (Operation::CommandCursor, document, None),
            Source::ChangeStream(document) => (Operation::ChangeStream, document, None),
        };
        command::prepare(
            mongo,
            &self.database.name(),
            document,
            command::Options { operation, session, read_preference, execution },
        )
    }
}

pub(super) fn driver_options<'js>(options: &Object<'js>) -> Result<native::CursorOptions<'js>> {
    let tailable = options.get::<_, Value>("tailable")?.as_bool() == Some(true);
    let await_data = options.get::<_, Value>("awaitData")?.as_bool() == Some(true);
    let cursor_type = tailable.then_some(if await_data { CursorType::TailableAwait } else { CursorType::Tailable });
    let batch_size = options.get::<_, Value>("batchSize")?.as_number().filter(|n| *n > 0.0).map(to_u32);
    let max_time = options
        .get::<_, Value>("maxTimeMS")?
        .as_number()
        .filter(|n| *n > 0.0)
        .map(|n| Duration::from_millis(to_u64(n)));
    let comment: Value = options.get("comment")?;
    Ok(native::CursorOptions {
        cursor_type,
        batch_size,
        max_time,
        comment: (!nullish(&comment)).then_some(comment),
        signal: Some(options.get("signal")?),
    })
}
