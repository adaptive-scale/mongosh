//! Database and collection identities, proxy lookup, and per-owner caches.

use rquickjs::{
    function::{Rest, This},
    proxy::{ProxyHandler, ProxyProperty, ProxyReceiver, ProxyTarget},
    Constructor, Ctx, Object, Proxy, Result, Value,
};

use crate::errors::ArgumentType as Arg;

use crate::{
    engine::msh,
    js::{argument, call, constructor_prototype, hidden},
};

use super::mongo;

pub(crate) enum Owner<'a, 'js> {
    Connection(&'a Object<'js>),
    Session(&'a Object<'js>),
}

pub(crate) fn cached<'js>(owner: Owner<'_, 'js>, name: &str) -> Result<Object<'js>> {
    let owner_object = match owner {
        Owner::Connection(object) | Owner::Session(object) => object,
    };
    cached_namespace(owner_object, "_databases", name, || {
        let constructor: Constructor = msh(owner_object.ctx()).get("Database")?;
        match owner {
            Owner::Session(session) => {
                constructor.construct((session.get::<_, Value>("_mongo")?, name, session.clone()))
            }
            Owner::Connection(mongo) => constructor.construct((mongo.clone(), name)),
        }
    })
}

fn cached_namespace<'js>(
    owner: &Object<'js>,
    field: &str,
    name: &str,
    build: impl FnOnce() -> Result<Object<'js>>,
) -> Result<Object<'js>> {
    let cache: Object = owner.get(field)?;
    if !cache.contains_key(name)? {
        cache.set(name, build()?)?;
    }
    cache.get(name)
}

pub(super) fn valid_collection_name(name: &str) -> bool {
    !name.is_empty() && !name.contains(['$', '\0'])
}

pub fn valid_database_name(name: &str) -> bool {
    !name.is_empty() && !name.contains(['/', '\\', '.', ' ', '"', '\0'])
}

#[derive(Clone, Copy)]
enum Namespace {
    Database,
    Collection,
}

impl Namespace {
    /// The collection a name selects when it is not a property of the target.
    fn child<'js>(self, target: &Object<'js>, name: &str) -> Result<Option<Object<'js>>> {
        if name.starts_with('_') || !valid_collection_name(name) || target.contains_key(name)? {
            return Ok(None);
        }
        match self {
            Self::Database => collection_named(target, name),
            Self::Collection => {
                let prefix: String = target.get("_name")?;
                collection_named(&target.get("_database")?, &format!("{prefix}.{name}"))
            }
        }
        .map(Some)
    }
}

/// Follow `db.name` or `collection.name` for completion, given the target of a shell proxy.
pub(crate) fn child_collection<'js>(target: &Object<'js>, name: &str) -> Result<Option<Object<'js>>> {
    match crate::help::shell_type(target.as_value())?.get::<Option<String>>()?.as_deref() {
        Some("Database") => Namespace::Database.child(target, name),
        Some("Collection") => Namespace::Collection.child(target, name),
        _ => Ok(None),
    }
}

fn lookup_proxy<'js>(
    target: Object<'js>,
    prop: Value<'js>,
    receiver: Value<'js>,
    namespace: Namespace,
) -> Result<Value<'js>> {
    let ctx = target.ctx();
    if let Some(name) = prop.as_string() {
        let name = name.to_string()?;
        if matches!(namespace, Namespace::Database) && name == "splice" {
            return Ok(Value::new_undefined(ctx.clone()));
        }
        if let Some(collection) = namespace.child(&target, &name)? {
            return Ok(collection.into_value());
        }
    }
    call(&ctx.globals().get("Reflect")?, "get", (target.clone(), prop, receiver))
}

fn make_proxy<'js>(ctx: &Ctx<'js>, target: Object<'js>, namespace: Namespace) -> Result<Object<'js>> {
    let handler = ProxyHandler::new(ctx.clone())?.with_getter(
        move |ProxyTarget(target), ProxyProperty(prop), ProxyReceiver(receiver)| {
            lookup_proxy(target, prop, receiver, namespace)
        },
    )?;
    Ok(Proxy::new(ctx.clone(), target, handler)?.into_inner())
}

pub(super) fn new_database<'js>(
    ctx: Ctx<'js>,
    This(receiver): This<Value<'js>>,
    Rest(args): Rest<Value<'js>>,
) -> Result<Object<'js>> {
    let proto = constructor_prototype(&ctx, &receiver)?;
    let target = Object::new_proto(ctx.clone(), Some(&proto))?;
    for (name, value) in [
        ("_mongo", argument(&ctx, &args, 0)),
        ("_name", argument(&ctx, &args, 1)),
        ("_session", argument(&ctx, &args, 2)),
        ("_collections", Object::new_proto(ctx.clone(), None)?.into_value()),
    ] {
        hidden(&target, name, value)?;
    }
    let proxy = make_proxy(&ctx, target.clone(), Namespace::Database)?;
    hidden(&target, "_proxy", proxy.clone())?;
    Ok(proxy)
}

pub(super) fn sibling<'js>(This(db): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let name = argument(db.ctx(), &args, 0);
    crate::errors::validate_argument(&name, &[Arg::String], 0, "Database.getSiblingDB")?;
    if let Some(session) = db.get::<_, Option<Object>>("_session")? {
        call(&session, "getDatabase", (name,))
    } else {
        call(&mongo(&db)?, "getDB", (name,))
    }
}

pub(super) fn collection<'js>(This(db): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let ctx = db.ctx();
    let name = argument(ctx, &args, 0);
    crate::errors::validate_argument(&name, &[Arg::String], 0, "Database.getColl")?;
    let name: String = name.get()?;
    collection_named(&db, &name)
}

fn collection_named<'js>(db: &Object<'js>, name: &str) -> Result<Object<'js>> {
    let ctx = db.ctx();
    if !valid_collection_name(name) {
        return Err(crate::errors::invalid(ctx, format!("Invalid collection name: {name}")));
    }
    cached_namespace(db, "_collections", name, || {
        let klass: Constructor = msh(ctx).get("Collection")?;
        let target: Object = klass.construct((mongo(db)?, db.get::<_, Value>("_proxy")?, name))?;
        make_proxy(ctx, target, Namespace::Collection)
    })
}
