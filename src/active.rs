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
    replica_set: RefCell<Option<Object<'js>>>,
    sharding: RefCell<Option<Object<'js>>>,
    streams: RefCell<Option<Object<'js>>>,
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

/// The value behind the `rs` global.
pub(crate) fn replica_set<'js>(ctx: &Ctx<'js>) -> Option<Object<'js>> {
    js::state::<Active>(ctx).replica_set.borrow().clone()
}

/// The value behind the `sh` global.
pub(crate) fn sharding<'js>(ctx: &Ctx<'js>) -> Option<Object<'js>> {
    js::state::<Active>(ctx).sharding.borrow().clone()
}

/// The value behind the `sp` global.
pub(crate) fn streams<'js>(ctx: &Ctx<'js>) -> Option<Object<'js>> {
    js::state::<Active>(ctx).streams.borrow().clone()
}

/// Select a database. `it` continues the current cursor only within one database.
pub(crate) fn set_database<'js>(ctx: &Ctx<'js>, database: Database<'js>) -> Result<()> {
    if self::database(ctx).as_deref() != Some(&*database) {
        js::state::<Active>(ctx).cursor.take();
    }
    js::state::<Active>(ctx).database.replace(Some(database.clone()));
    let replica_set = ShellClass::ReplicaSet.construct(ctx, (database.clone(),))?;
    js::state::<Active>(ctx).replica_set.replace(Some(replica_set));
    let sharding = ShellClass::Shard.construct(ctx, (database.clone(),))?;
    js::state::<Active>(ctx).sharding.replace(Some(sharding));
    let streams = crate::streams::of(ctx, database)?;
    js::state::<Active>(ctx).streams.replace(Some(streams));
    Ok(())
}

/// The cursor that `it` continues.
pub(crate) fn cursor<'js>(ctx: &Ctx<'js>) -> Option<Object<'js>> {
    js::state::<Active>(ctx).cursor.borrow().clone()
}

pub(crate) fn set_cursor<'js>(cursor: &Object<'js>) {
    js::state::<Active>(cursor.ctx()).cursor.replace(Some(cursor.clone()));
}
