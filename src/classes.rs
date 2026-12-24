//! The constructors of the shell's own JavaScript classes.

use std::{cell::RefCell, collections::HashMap};

use rquickjs::{function::IntoArgs, Constructor, Ctx, FromJs, IntoJs, Object, Result, Value};

use crate::js;

macro_rules! shell_classes {
    ($($name:ident),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub(crate) enum ShellClass {
            $($name,)+
        }

        impl ShellClass {
            pub(crate) const fn name(self) -> &'static str {
                match self {
                    $(Self::$name => stringify!($name),)+
                }
            }

            pub(crate) fn from_name(name: &str) -> Option<Self> {
                match name {
                    $(stringify!($name) => Some(Self::$name),)+
                    _ => None,
                }
            }
        }
    };
}

shell_classes! {
    AbstractCursor,
    AggregationCursor,
    Bulk,
    BulkFindOp,
    BulkWriteResult,
    ChangeStreamCursor,
    ClientBulkWriteResult,
    ClientEncryption,
    Collection,
    CommandResult,
    Cursor,
    CursorIterationResult,
    Database,
    DeleteResult,
    DriverBulkWriteResult,
    Explainable,
    ExplainableCursor,
    Help,
    InsertManyResult,
    InsertOneResult,
    KeyVault,
    Mongo,
    PlanCache,
    ReadPreference,
    ReplicaSet,
    RunCommandCursor,
    Session,
    Shard,
    ShellConfig,
    ShellLog,
    StreamProcessor,
    Streams,
    UpdateResult,
    WriteConcern,
    WriteError,
}

#[derive(Default)]
struct Classes<'js>(RefCell<HashMap<ShellClass, Constructor<'js>>>);

js::js_state!(Classes);

pub(crate) fn register(ctx: &Ctx<'_>) -> Result<()> {
    js::install(ctx, Classes::default())
}

impl ShellClass {
    /// Make the constructor available to the rest of the shell.
    pub(crate) fn define<'js>(self, ctx: &Ctx<'js>, constructor: impl IntoJs<'js>) -> Result<()> {
        let constructor = constructor.into_js(ctx)?.get()?;
        js::state::<Classes>(ctx).0.borrow_mut().insert(self, constructor);
        Ok(())
    }

    pub(crate) fn constructor<'js>(self, ctx: &Ctx<'js>) -> Constructor<'js> {
        let classes = js::state::<Classes>(ctx);
        let constructor = classes.0.borrow().get(&self).cloned();
        constructor.unwrap_or_else(|| panic!("{} is defined at startup", self.name()))
    }

    pub(crate) fn prototype<'js>(self, ctx: &Ctx<'js>) -> Result<Object<'js>> {
        self.constructor(ctx).get("prototype")
    }

    pub(crate) fn construct<'js, T: FromJs<'js>>(self, ctx: &Ctx<'js>, args: impl IntoArgs<'js>) -> Result<T> {
        self.constructor(ctx).construct(args)
    }

    /// Whether a value has this class on its prototype chain.
    pub(crate) fn is_instance(self, value: &Value<'_>) -> bool {
        value.as_object().is_some_and(|object| object.is_instance_of(self.constructor(value.ctx())))
    }
}
