use std::cell::OnceCell;

use rquickjs::{
    class::{Trace, Tracer},
    Class, Object, Result,
};

use super::{namespace, reveal, Collection, Handle, Mongo, Session, State};
use crate::{classes::ShellClass, errors};

pub(crate) struct DatabaseState<'js> {
    mongo: Mongo<'js>,
    name: String,
    session: Option<Session<'js>>,
    collections: Object<'js>,
    proxy: OnceCell<Object<'js>>,
}

crate::js::native_class!(DatabaseState as "Database", Readable);

impl<'js> Trace<'js> for DatabaseState<'js> {
    fn trace<'a>(&self, tracer: Tracer<'a, 'js>) {
        self.mongo.trace(tracer);
        self.session.trace(tracer);
        self.collections.trace(tracer);
        if let Some(proxy) = self.proxy.get() {
            proxy.trace(tracer);
        }
    }
}

impl<'js> State<'js> for DatabaseState<'js> {
    fn object(state: &Class<'js, Self>) -> Object<'js> {
        state.borrow().proxy.get().unwrap_or(state).clone()
    }
}

/// A database, possibly bound to a session. Properties it does not have select its collections.
pub(crate) type Database<'js> = Handle<'js, DatabaseState<'js>>;

impl<'js> Database<'js> {
    pub(crate) fn new(
        prototype: &Object<'js>,
        mongo: Mongo<'js>,
        name: String,
        session: Option<Session<'js>>,
    ) -> Result<Self> {
        let collections = Object::new_proto(prototype.ctx().clone(), None)?;
        let state = DatabaseState { mongo, name, session, collections, proxy: OnceCell::new() };
        let target = Self::create(prototype, state)?.state;
        let proxy = namespace::database_proxy(&target)?;
        target.borrow().proxy.get_or_init(|| proxy);
        Ok(target.into())
    }

    pub(crate) fn mongo(&self) -> Mongo<'js> {
        self.state.borrow().mongo.clone()
    }

    pub(crate) fn name(&self) -> String {
        self.state.borrow().name.clone()
    }

    pub(crate) fn session(&self) -> Option<Session<'js>> {
        self.state.borrow().session.clone()
    }

    fn collections(&self) -> Object<'js> {
        self.state.borrow().collections.clone()
    }

    /// The collection with this name. Every lookup returns the same object.
    pub(crate) fn collection(&self, name: &str) -> Result<Collection<'js>> {
        let ctx = self.ctx();
        if !namespace::valid_collection_name(name) {
            return Err(errors::invalid(ctx, format!("Invalid collection name: {name}")));
        }
        namespace::cached(&self.collections(), name, || {
            Collection::new(&ShellClass::Collection.prototype(ctx)?, self.clone(), name.to_owned())
        })
    }

    /// Another database on the same connection, and in the same session.
    pub(crate) fn sibling(&self, name: &str) -> Result<Self> {
        match self.session() {
            Some(session) => session.database(name),
            None => self.mongo().database(name),
        }
    }

    pub(crate) fn reveal(prototype: &Object<'js>) -> Result<()> {
        reveal(prototype, "_mongo", Self::mongo)?;
        reveal(prototype, "_name", Self::name)?;
        reveal(prototype, "_session", Self::session)?;
        reveal(prototype, "_collections", Self::collections)
    }
}
