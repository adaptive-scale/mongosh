//! The database, cursor and caches that the shell currently works with.

use std::{
    cell::{Cell, RefCell},
    time::Instant,
};

use rquickjs::{Ctx, Object, Result};

use crate::{classes::ShellClass, handles::Database, js, native::ClientId};

/// Names offered by completion, valid for a short time and for one owner.
pub(crate) struct NameCache<'js> {
    pub(crate) owner: Object<'js>,
    pub(crate) client: Option<ClientId>,
    pub(crate) names: Vec<String>,
    pub(crate) at: Instant,
}

#[derive(Default)]
pub(crate) struct Active<'js> {
    database: RefCell<Option<Database<'js>>>,
    /// In the order of `Helper::ALL`.
    helpers: RefCell<Vec<Object<'js>>>,
    cursor: RefCell<Option<Object<'js>>>,
    /// Whether the connected server is an enterprise build.
    pub(crate) enterprise: Cell<bool>,
    pub(crate) collection_names: RefCell<Option<NameCache<'js>>>,
    pub(crate) collection_fields: RefCell<Option<NameCache<'js>>>,
}

js::js_state!(Active);

pub(crate) fn register(ctx: &Ctx<'_>) -> Result<()> {
    js::install(ctx, Active::default())
}

/// The value behind the `db` global.
pub(crate) fn database<'js>(ctx: &Ctx<'js>) -> Option<Database<'js>> {
    js::state::<Active>(ctx).database.borrow().clone()
}

/// A global that administers the deployment of the active database.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Helper {
    ReplicaSet,
    Sharding,
    Streams,
}

impl Helper {
    pub(crate) const ALL: [Self; 3] = [Self::ReplicaSet, Self::Sharding, Self::Streams];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::ReplicaSet => "rs",
            Self::Sharding => "sh",
            Self::Streams => "sp",
        }
    }

    pub(crate) fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|helper| helper.name() == name)
    }

    fn create<'js>(self, ctx: &Ctx<'js>, database: Database<'js>) -> Result<Object<'js>> {
        match self {
            Self::ReplicaSet => ShellClass::ReplicaSet.construct(ctx, (database,)),
            Self::Sharding => ShellClass::Shard.construct(ctx, (database,)),
            Self::Streams => crate::streams::of(ctx, database),
        }
    }
}

/// The value behind the global of a helper, once there is a database.
pub(crate) fn helper<'js>(ctx: &Ctx<'js>, helper: Helper) -> Option<Object<'js>> {
    js::state::<Active>(ctx).helpers.borrow().get(helper as usize).cloned()
}

/// Select a database. `it` continues the current cursor only within one database.
pub(crate) fn set_database<'js>(ctx: &Ctx<'js>, database: Database<'js>) -> Result<()> {
    if self::database(ctx).as_deref() != Some(&*database) {
        js::state::<Active>(ctx).cursor.take();
    }
    js::state::<Active>(ctx).database.replace(Some(database.clone()));
    let helpers = Helper::ALL.into_iter().map(|helper| helper.create(ctx, database.clone())).collect::<Result<_>>()?;
    js::state::<Active>(ctx).helpers.replace(helpers);
    Ok(())
}

/// The cursor that `it` continues.
pub(crate) fn cursor<'js>(ctx: &Ctx<'js>) -> Option<Object<'js>> {
    js::state::<Active>(ctx).cursor.borrow().clone()
}

pub(crate) fn set_cursor<'js>(cursor: &Object<'js>) {
    js::state::<Active>(cursor.ctx()).cursor.replace(Some(cursor.clone()));
}
