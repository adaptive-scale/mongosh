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
        matches!(self, Self::Failed | Self::Exhausted | Self::Killed)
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
        batch.prop("lifecycle", Property::from(Class::instance(batch.ctx().clone(), CursorState(Self::Unopened))?))
    }

    pub(super) fn get(batch: &Object<'_>) -> Result<Self> {
        let state: Class<CursorState> = batch.get("lifecycle")?;
        let current = state.try_borrow()?.0;
        Ok(current)
    }

    pub(super) fn set(self, batch: &Object<'_>) -> Result<()> {
        let state: Class<CursorState> = batch.get("lifecycle")?;
        state.try_borrow_mut()?.0 = self;
        Ok(())
    }
}

// The JavaScript cursor owns the driver handle for as long as it is reachable.
struct CursorState(Lifecycle);

impl Drop for CursorState {
    fn drop(&mut self) {
        if let Some(handle) = self.0.handle() {
            crate::native::cursor_close(handle);
        }
    }
}

// The state holds no JavaScript values.
unsafe impl<'js> JsLifetime<'js> for CursorState {
    type Changed<'to> = Self;
}

impl<'js> Trace<'js> for CursorState {
    fn trace<'a>(&self, _: Tracer<'a, 'js>) {}
}

impl<'js> JsClass<'js> for CursorState {
    const NAME: &'static str = "CursorLifecycle";
    type Mutable = Writable;

    fn constructor(_: &Ctx<'js>) -> Result<Option<Constructor<'js>>> {
        Ok(None)
    }
}
