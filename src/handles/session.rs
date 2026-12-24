use std::cell::{Cell, RefCell};

use rquickjs::{
    class::{Trace, Tracer},
    Object, Result, Value,
};

use super::{namespace, reveal, Database, Handle, Mongo, State};
use crate::{
    errors::{self, ErrorClass},
    native::{EndedTransaction, SessionId},
};

/// The options a session was started with.
pub(crate) struct SessionOptions<'js>(pub(crate) Object<'js>);

impl<'js> SessionOptions<'js> {
    pub(crate) fn transaction_defaults(&self) -> Result<Option<Object<'js>>> {
        self.0.get("defaultTransactionOptions")
    }

    pub(crate) fn snapshot(&self) -> Result<bool> {
        Ok(self.0.get::<_, Option<bool>>("snapshot")? == Some(true))
    }
}

pub(crate) struct SessionState<'js> {
    mongo: Mongo<'js>,
    options: Object<'js>,
    id: SessionId,
    ended: Cell<bool>,
    in_transaction: Cell<bool>,
    ended_transaction: Cell<Option<EndedTransaction>>,
    /// An operation time that the driver does not accept but mongosh stores.
    untyped_operation_time: RefCell<Option<Value<'js>>>,
    databases: Object<'js>,
}

crate::js::native_class!(SessionState as "Session", Readable);

impl<'js> Trace<'js> for SessionState<'js> {
    fn trace<'a>(&self, tracer: Tracer<'a, 'js>) {
        self.mongo.trace(tracer);
        self.options.trace(tracer);
        self.untyped_operation_time.borrow().trace(tracer);
        self.databases.trace(tracer);
    }
}

impl<'js> State<'js> for SessionState<'js> {}

/// A session on a connection.
pub(crate) type Session<'js> = Handle<'js, SessionState<'js>>;

impl<'js> Session<'js> {
    /// Create a session and record it on its connection.
    pub(crate) fn new(prototype: &Object<'js>, mongo: Mongo<'js>, options: Object<'js>, id: SessionId) -> Result<Self> {
        let state = SessionState {
            mongo: mongo.clone(),
            options,
            id,
            ended: Cell::new(false),
            in_transaction: Cell::new(false),
            ended_transaction: Cell::new(None),
            untyped_operation_time: RefCell::default(),
            databases: Object::new_proto(prototype.ctx().clone(), None)?,
        };
        let session = Self::create(prototype, state)?;
        mongo.add_session(session.clone());
        Ok(session)
    }

    pub(crate) fn mongo(&self) -> Mongo<'js> {
        self.state.borrow().mongo.clone()
    }

    pub(crate) fn options(&self) -> SessionOptions<'js> {
        SessionOptions(self.state.borrow().options.clone())
    }

    /// The driver's session, which is gone once the session has ended.
    pub(crate) fn id(&self) -> SessionId {
        self.state.borrow().id
    }

    /// The driver's session, or an error once the session has ended.
    pub(crate) fn active_id(&self) -> Result<SessionId> {
        if self.ended() {
            return Err(errors::thrown(
                self.ctx(),
                ErrorClass::MongoExpiredSessionError,
                "Use of expired sessions is not permitted",
            ));
        }
        Ok(self.id())
    }

    pub(crate) fn ended(&self) -> bool {
        self.state.borrow().ended.get()
    }

    /// Mark the session as ended, along with what became of its last transaction.
    pub(crate) fn end(&self, transaction: Option<EndedTransaction>) {
        let state = self.state.borrow();
        state.ended_transaction.set(transaction);
        state.ended.set(true);
        state.mongo.remove_session(self);
    }

    pub(crate) fn in_transaction(&self) -> bool {
        self.state.borrow().in_transaction.get()
    }

    pub(crate) fn set_in_transaction(&self, active: bool) {
        self.state.borrow().in_transaction.set(active);
    }

    pub(crate) fn ended_transaction(&self) -> Option<EndedTransaction> {
        self.state.borrow().ended_transaction.get()
    }

    pub(crate) fn set_ended_transaction(&self, transaction: EndedTransaction) {
        self.state.borrow().ended_transaction.set(Some(transaction));
    }

    pub(crate) fn untyped_operation_time(&self) -> Option<Value<'js>> {
        self.state.borrow().untyped_operation_time.borrow().clone()
    }

    pub(crate) fn set_untyped_operation_time(&self, time: Option<Value<'js>>) {
        self.state.borrow().untyped_operation_time.replace(time);
    }

    fn databases(&self) -> Object<'js> {
        self.state.borrow().databases.clone()
    }

    /// The database with this name, whose operations run in this session.
    pub(crate) fn database(&self, name: &str) -> Result<Database<'js>> {
        namespace::cached_database(&self.databases(), name, &self.mongo(), Some(self))
    }

    pub(crate) fn reveal(prototype: &Object<'js>) -> Result<()> {
        reveal(prototype, "_mongo", Self::mongo)?;
        reveal(prototype, "_options", |session: &Self| session.options().0)?;
        reveal(prototype, "_handle", Self::id)?;
        reveal(prototype, "_ended", Self::ended)?;
        reveal(prototype, "_inTransaction", Self::in_transaction)?;
        reveal(prototype, "_databases", Self::databases)
    }

    /// A session that the driver does not know, for tests that never reach it.
    #[cfg(test)]
    pub(crate) fn sample(ctx: &rquickjs::Ctx<'js>) -> Result<Self> {
        let prototype = crate::classes::ShellClass::Session.prototype(ctx)?;
        Self::new(&prototype, Mongo::sample(ctx)?, Object::new(ctx.clone())?, SessionId::unregistered())
    }
}
