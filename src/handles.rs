//! The objects that scripts hold for connections, databases, collections and sessions.
//!
//! Each of them keeps its state in Rust, out of reach of scripts. A handle pairs
//! that state with the JavaScript object, so that shell code works with types
//! instead of property names. Getters on the prototypes keep the state readable
//! under the names that mongosh uses.

use std::ops::Deref;

use rquickjs::{
    class::{JsClass, Trace, Tracer},
    function::This,
    object::Accessor,
    Class, Ctx, Error, FromJs, IntoJs, Object, Result, Value,
};

use crate::js::properties::proxy_target;

mod collection;
mod database;
mod helper;
mod mongo;
mod namespace;
mod session;

pub(crate) use collection::Collection;
pub(crate) use database::Database;
pub(crate) use helper::Helper;
pub(crate) use mongo::{Address, Mongo};
pub(crate) use namespace::{child_collection, valid_database_name};
pub(crate) use session::Session;

/// Rust state that belongs to one kind of shell object.
pub(crate) trait State<'js>: JsClass<'js> {
    /// The object that scripts see, which for some kinds is a proxy.
    fn object(state: &Class<'js, Self>) -> Object<'js> {
        state.as_inner().clone()
    }
}

/// A shell object together with its state. It dereferences to the object, or to
/// the proxy that a script put around it.
pub(crate) struct Handle<'js, S: State<'js>> {
    object: Object<'js>,
    state: Class<'js, S>,
}

impl<'js, S: State<'js>> Handle<'js, S> {
    fn create(prototype: &Object<'js>, state: S) -> Result<Self> {
        Class::instance_proto(state, prototype.clone()).map(Self::from)
    }

    /// The handle behind a value or its proxy, if the value is of this kind.
    pub(crate) fn find(value: Value<'js>) -> Option<Self> {
        let target = proxy_target(value.clone())?;
        let handle = Self::from(target.clone().into_object()?.into_class().ok()?);
        // Calls through a script's own proxy have to keep reaching it.
        let object = value.into_object().filter(|object| *object.as_value() != target);
        Some(Self { object: object.unwrap_or(handle.object), state: handle.state })
    }
}

impl<'js, S: State<'js>> From<Class<'js, S>> for Handle<'js, S> {
    fn from(state: Class<'js, S>) -> Self {
        Self { object: S::object(&state), state }
    }
}

impl<'js, S: State<'js>> Clone for Handle<'js, S> {
    fn clone(&self) -> Self {
        Self { object: self.object.clone(), state: self.state.clone() }
    }
}

impl<'js, S: State<'js>> PartialEq for Handle<'js, S> {
    fn eq(&self, other: &Self) -> bool {
        self.state.as_inner() == other.state.as_inner()
    }
}

impl<'js, S: State<'js>> Deref for Handle<'js, S> {
    type Target = Object<'js>;

    fn deref(&self) -> &Object<'js> {
        &self.object
    }
}

impl<'js, S: State<'js>> Trace<'js> for Handle<'js, S> {
    fn trace<'a>(&self, tracer: Tracer<'a, 'js>) {
        self.object.trace(tracer);
        self.state.trace(tracer);
    }
}

impl<'js, S: State<'js>> FromJs<'js> for Handle<'js, S> {
    fn from_js(_: &Ctx<'js>, value: Value<'js>) -> Result<Self> {
        let kind = value.type_name();
        Self::find(value).ok_or_else(|| Error::new_from_js(kind, S::NAME))
    }
}

impl<'js, S: State<'js>> IntoJs<'js> for Handle<'js, S> {
    fn into_js(self, _: &Ctx<'js>) -> Result<Value<'js>> {
        Ok(self.object.into_value())
    }
}

/// Implement what QuickJS needs to know about a type of state.
macro_rules! state_class {
    ($state:ident, $name:literal) => {
        crate::js::js_state!($state);

        impl<'js> ::rquickjs::class::JsClass<'js> for $state<'js> {
            const NAME: &'static str = $name;
            type Mutable = ::rquickjs::class::Readable;

            fn constructor(_: &::rquickjs::Ctx<'js>) -> ::rquickjs::Result<Option<::rquickjs::Constructor<'js>>> {
                Ok(None)
            }
        }
    };
}
use state_class;

/// Let scripts read a part of the state as a property. It is undefined on the prototype itself.
fn reveal<'js, S, T>(prototype: &Object<'js>, name: &str, read: fn(&Handle<'js, S>) -> T) -> Result<()>
where
    S: State<'js> + 'js,
    T: IntoJs<'js> + 'js,
{
    let getter = move |ctx: Ctx<'js>, This(receiver): This<Value<'js>>| match Handle::find(receiver) {
        Some(handle) => read(&handle).into_js(&ctx),
        None => Ok(Value::new_undefined(ctx)),
    };
    prototype.prop(name, Accessor::from(getter).configurable())
}
