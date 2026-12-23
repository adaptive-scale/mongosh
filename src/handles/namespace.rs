//! Names of databases and collections, their caches, and lookup through `db.name`.

use rquickjs::{
    class::Class,
    proxy::{ProxyHandler, ProxyProperty, ProxyReceiver, ProxyTarget},
    FromJs, IntoJs, Object, Proxy, Result, Value,
};

use super::{
    collection::CollectionState, database::DatabaseState, Collection, Database, Handle, Mongo, Session, State,
};
use crate::{
    errors,
    js::{call, Builtin},
};

pub(super) fn valid_collection_name(name: &str) -> bool {
    !name.is_empty() && !name.contains(['$', '\0'])
}

pub(crate) fn valid_database_name(name: &str) -> bool {
    !name.is_empty() && !name.contains(['/', '\\', '.', ' ', '"', '\0'])
}

/// The entry of a cache, which is built when the name is first used.
pub(super) fn cached<'js, T: FromJs<'js> + IntoJs<'js>>(
    cache: &Object<'js>,
    name: &str,
    build: impl FnOnce() -> Result<T>,
) -> Result<T> {
    if !cache.contains_key(name)? {
        cache.set(name, build()?)?;
    }
    cache.get(name)
}

pub(super) fn cached_database<'js>(
    cache: &Object<'js>,
    name: &str,
    mongo: &Mongo<'js>,
    session: Option<&Session<'js>>,
) -> Result<Database<'js>> {
    if !valid_database_name(name) {
        return Err(errors::invalid(mongo.ctx(), format!("Invalid database name: {name}")));
    }
    cached(cache, name, || mongo.new_database(name, session))
}

/// A database or collection, whose unknown properties are collections.
trait Parent<'js> {
    fn child(&self, name: &str) -> Result<Collection<'js>>;

    /// Whether to leave a property undefined that would otherwise be a collection.
    fn hides(_name: &str) -> bool {
        false
    }
}

impl<'js> Parent<'js> for Database<'js> {
    fn child(&self, name: &str) -> Result<Collection<'js>> {
        self.collection(name)
    }

    fn hides(name: &str) -> bool {
        name == "splice"
    }
}

impl<'js> Parent<'js> for Collection<'js> {
    fn child(&self, name: &str) -> Result<Collection<'js>> {
        self.database().collection(&format!("{}.{name}", self.name()))
    }
}

/// The collection a name selects when it is not a property of the target.
fn select<'js>(parent: &impl Parent<'js>, target: &Object<'js>, name: &str) -> Result<Option<Collection<'js>>> {
    if name.starts_with('_') || !valid_collection_name(name) || target.contains_key(name)? {
        return Ok(None);
    }
    parent.child(name).map(Some)
}

/// Follow `db.name` or `collection.name` for completion, given the target of a shell proxy.
pub(crate) fn child_collection<'js>(target: &Object<'js>, name: &str) -> Result<Option<Collection<'js>>> {
    if let Some(database) = Database::find(target.clone().into_value()) {
        select(&database, target, name)
    } else if let Some(collection) = Collection::find(target.clone().into_value()) {
        select(&collection, target, name)
    } else {
        Ok(None)
    }
}

fn proxy<'js, S>(target: &Class<'js, S>) -> Result<Object<'js>>
where
    S: State<'js> + 'js,
    Handle<'js, S>: Parent<'js>,
{
    let ctx = target.ctx();
    let lookup = |ProxyTarget(target): ProxyTarget<'js>, ProxyProperty(property): ProxyProperty<'js>, receiver| {
        let ProxyReceiver(receiver): ProxyReceiver<'js> = receiver;
        let ctx = target.ctx();
        if let (Some(name), Some(parent)) = (property.as_string(), Handle::<S>::find(target.clone().into_value())) {
            let name = name.to_string()?;
            if Handle::<S>::hides(&name) {
                return Ok(Value::new_undefined(ctx.clone()));
            }
            if let Some(collection) = select(&parent, &target, &name)? {
                return collection.into_js(ctx);
            }
        }
        call(&Builtin::Reflect.get(ctx)?, "get", (target.clone(), property, receiver))
    };
    let handler = ProxyHandler::new(ctx.clone())?.with_getter(lookup)?;
    Ok(Proxy::new(ctx.clone(), target.as_inner().clone(), handler)?.into_inner())
}

pub(super) fn database_proxy<'js>(target: &Class<'js, DatabaseState<'js>>) -> Result<Object<'js>> {
    proxy(target)
}

pub(super) fn collection_proxy<'js>(target: &Class<'js, CollectionState<'js>>) -> Result<Object<'js>> {
    proxy(target)
}
