//! Ownership of the shell cursor's driver handle, independent of buffered documents.

use rquickjs::{
    class::{JsClass, Trace, Tracer, Writable},
    object::Property,
    Class, Constructor, Ctx, JsLifetime, Object, Result,
};

use crate::native::CursorId;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Lifecycle {
    Unopened,
    Opening,
    Live(CursorId),
    Fetching(CursorId),
    Failed,
    Exhausted,
    Killed,
}

impl Lifecycle {
    pub(super) fn started(self) -> bool {
        !matches!(self, Self::Unopened)
    }

    pub(super) fn closed(self) -> bool {
        matches!(self, Self::Exhausted | Self::Killed)
    }

    pub(super) fn killed(self) -> bool {
        matches!(self, Self::Killed)
    }

    pub(super) fn handle(self) -> Option<CursorId> {
        match self {
            Self::Live(handle) | Self::Fetching(handle) => Some(handle),
            _ => None,
        }
    }

    pub(super) fn install(batch: &Object<'_>) -> Result<()> {
        batch.prop("lifecycle", Property::from(Class::instance(batch.ctx().clone(), Self::Unopened)?))
    }

    pub(super) fn get(batch: &Object<'_>) -> Result<Self> {
        let state: Class<Self> = batch.get("lifecycle")?;
        let current = *state.try_borrow()?;
        Ok(current)
    }

    pub(super) fn set(self, batch: &Object<'_>) -> Result<()> {
        let state: Class<Self> = batch.get("lifecycle")?;
        *state.try_borrow_mut()? = self;
        Ok(())
    }
}

// This class contains only a numeric driver handle.
unsafe impl<'js> JsLifetime<'js> for Lifecycle {
    type Changed<'to> = Self;
}

impl<'js> Trace<'js> for Lifecycle {
    fn trace<'a>(&self, _: Tracer<'a, 'js>) {}
}

impl<'js> JsClass<'js> for Lifecycle {
    const NAME: &'static str = "CursorLifecycle";
    type Mutable = Writable;

    fn constructor(_: &Ctx<'js>) -> Result<Option<Constructor<'js>>> {
        Ok(None)
    }
}
