use rquickjs::{
    class::{Trace, Tracer},
    Object, Result,
};

use super::{reveal, Database, Handle, Mongo, State};

pub(crate) struct HelperState<'js> {
    database: Database<'js>,
}

crate::js::native_class!(HelperState as "Helper", Readable);

impl<'js> Trace<'js> for HelperState<'js> {
    fn trace<'a>(&self, tracer: Tracer<'a, 'js>) {
        self.database.trace(tracer);
    }
}

impl<'js> State<'js> for HelperState<'js> {}

/// The `rs` or `sh` object, which administers the deployment of one database.
pub(crate) type Helper<'js> = Handle<'js, HelperState<'js>>;

impl<'js> Helper<'js> {
    pub(crate) fn new(prototype: &Object<'js>, database: Database<'js>) -> Result<Self> {
        Self::create(prototype, HelperState { database })
    }

    pub(crate) fn database(&self) -> Database<'js> {
        self.state.borrow().database.clone()
    }

    pub(crate) fn mongo(&self) -> Mongo<'js> {
        self.state.borrow().database.mongo()
    }

    pub(crate) fn reveal(prototype: &Object<'js>) -> Result<()> {
        reveal(prototype, "_database", Self::database)
    }
}
