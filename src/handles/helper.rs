use rquickjs::{
    class::{Trace, Tracer},
    function::This,
    Ctx, FromJs, Object, Result, Value,
};

use super::{reveal, Database, Handle, Mongo, State};
use crate::js::constructor_prototype;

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

/// The `rs`, `sh` or `sp` object, which administers the deployment of one database.
pub(crate) type Helper<'js> = Handle<'js, HelperState<'js>>;

impl<'js> Helper<'js> {
    /// The constructor of the classes of these objects.
    pub(crate) fn construct(ctx: Ctx<'js>, This(receiver): This<Value<'js>>, database: Database<'js>) -> Result<Self> {
        Self::create(&constructor_prototype(&ctx, &receiver)?, HelperState { database })
    }

    /// How the object prints.
    pub(crate) fn describe(&self, class: &str) -> String {
        let database = self.database();
        format!("{class} class connected to {} via db {}", database.mongo().redacted_uri(), database.name())
    }

    /// Run a command on the admin database.
    pub(crate) fn admin<T: FromJs<'js>>(&self, command: Object<'js>) -> Result<T> {
        crate::command::run_named(&self.mongo(), "admin", command, Default::default())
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
