use std::cell::OnceCell;

use rquickjs::{
    class::{Trace, Tracer},
    Class, Object, Result,
};

use super::{namespace, reveal, Database, Handle, Mongo, State};

pub(crate) struct CollectionState<'js> {
    database: Database<'js>,
    name: String,
    proxy: OnceCell<Object<'js>>,
}

crate::js::native_class!(CollectionState as "Collection", Readable);

impl<'js> Trace<'js> for CollectionState<'js> {
    fn trace<'a>(&self, tracer: Tracer<'a, 'js>) {
        self.database.trace(tracer);
        if let Some(proxy) = self.proxy.get() {
            proxy.trace(tracer);
        }
    }
}

impl<'js> State<'js> for CollectionState<'js> {
    fn object(state: &Class<'js, Self>) -> Object<'js> {
        state.borrow().proxy.get().unwrap_or(state).clone()
    }
}

/// A collection. Properties it does not have select its subcollections.
pub(crate) type Collection<'js> = Handle<'js, CollectionState<'js>>;

impl<'js> Collection<'js> {
    pub(crate) fn new(prototype: &Object<'js>, database: Database<'js>, name: String) -> Result<Self> {
        let state = CollectionState { database, name, proxy: OnceCell::new() };
        let target = Self::create(prototype, state)?.state;
        let proxy = namespace::collection_proxy(&target)?;
        target.borrow().proxy.get_or_init(|| proxy);
        Ok(target.into())
    }

    pub(crate) fn database(&self) -> Database<'js> {
        self.state.borrow().database.clone()
    }

    pub(crate) fn mongo(&self) -> Mongo<'js> {
        self.state.borrow().database.mongo()
    }

    pub(crate) fn name(&self) -> String {
        self.state.borrow().name.clone()
    }

    /// The namespace, as `database.collection`.
    pub(crate) fn full_name(&self) -> String {
        let state = self.state.borrow();
        format!("{}.{}", state.database.name(), state.name)
    }

    pub(crate) fn reveal(prototype: &Object<'js>) -> Result<()> {
        reveal(prototype, "_mongo", Self::mongo)?;
        reveal(prototype, "_database", Self::database)?;
        reveal(prototype, "_name", Self::name)
    }
}
