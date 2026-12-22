use rquickjs::{Ctx, Exception, FromJs, IntoJs, Result, Value};

// The shell stores handles as JavaScript numbers. Distinct Rust types keep a
// connection, a session, and a cursor from being mixed up at driver call sites.
macro_rules! handle {
    ($name:ident, $kind:literal) => {
        #[derive(Clone, Copy, PartialEq, Eq, Hash)]
        pub(crate) struct $name(pub(super) u32);

        impl<'js> FromJs<'js> for $name {
            fn from_js(ctx: &Ctx<'js>, value: Value<'js>) -> Result<Self> {
                if let Some(number) = value.as_number() {
                    let id = number as u32;
                    if id != 0 && f64::from(id) == number {
                        return Ok(Self(id));
                    }
                }
                Err(Exception::throw_type(ctx, concat!($kind, " must be a handle")))
            }
        }

        impl<'js> IntoJs<'js> for $name {
            fn into_js(self, ctx: &Ctx<'js>) -> Result<Value<'js>> {
                Ok(Value::new_number(ctx.clone(), f64::from(self.0)))
            }
        }
    };
}

handle!(ClientId, "client");
handle!(CursorId, "cursor");
handle!(SessionId, "session");

// Holds a registered handle until its JavaScript owner has been installed.
pub(crate) struct Pending<T: Copy> {
    handle: Option<T>,
    release: fn(T),
}

impl<T: Copy> Pending<T> {
    pub(super) fn new(handle: T, release: fn(T)) -> Self {
        Self { handle: Some(handle), release }
    }

    pub(crate) fn id(&self) -> T {
        self.handle.expect("pending handle")
    }

    pub(crate) fn publish(mut self) {
        self.handle = None;
    }
}

impl<T: Copy> Drop for Pending<T> {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            (self.release)(handle);
        }
    }
}

// Driver calls may run JavaScript while a resource is checked out. Keep its
// slot reserved until the call returns, or until a callback closes it.
pub(super) enum Slot<T> {
    Available(T),
    InFlight,
    Closing,
}

impl<T> Slot<T> {
    pub(super) fn available(&self) -> Option<&T> {
        match self {
            Self::Available(value) => Some(value),
            Self::InFlight | Self::Closing => None,
        }
    }

    pub(super) fn checkout(&mut self) -> Option<T> {
        if !matches!(self, Self::Available(_)) {
            return None;
        }
        let Self::Available(value) = std::mem::replace(self, Self::InFlight) else { unreachable!() };
        Some(value)
    }

    pub(super) fn request_close(&mut self) -> bool {
        if matches!(self, Self::Available(_)) {
            return true;
        }
        *self = Self::Closing;
        false
    }

    pub(super) fn into_available(self) -> Option<T> {
        match self {
            Self::Available(value) => Some(value),
            Self::InFlight | Self::Closing => None,
        }
    }
}

pub(super) fn complete<K: Eq + std::hash::Hash, T>(
    entries: &mut std::collections::HashMap<K, Slot<T>>,
    key: &K,
    value: T,
    keep: bool,
) -> Option<T> {
    let Some(slot) = entries.get_mut(key) else { return Some(value) };
    if keep && matches!(slot, Slot::InFlight) {
        *slot = Slot::Available(value);
        return None;
    }
    entries.remove(key);
    Some(value)
}

pub(super) fn close<K: Eq + std::hash::Hash, T>(
    entries: &mut std::collections::HashMap<K, Slot<T>>,
    key: &K,
) -> Option<T> {
    if entries.get_mut(key)?.request_close() {
        entries.remove(key)?.into_available()
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn unpublished_handle_is_released_exactly_once() {
        use std::cell::Cell;

        thread_local! {
            static RELEASED: Cell<Option<u32>> = const { Cell::new(None) };
        }

        fn release(handle: u32) {
            assert_eq!(RELEASED.replace(Some(handle)), None);
        }

        Pending::new(1, release).publish();
        assert_eq!(RELEASED.get(), None);

        let pending = Pending::new(2, release);
        assert_eq!(pending.id(), 2);
        drop(pending);
        assert_eq!(RELEASED.get(), Some(2));
    }

    #[test]
    fn closing_a_checked_out_handle_prevents_its_restoration() {
        let mut entries = HashMap::from([(1, Slot::Available("cursor"))]);
        let cursor = entries.get_mut(&1).unwrap().checkout().unwrap();
        assert_eq!(entries.get_mut(&1).unwrap().checkout(), None);
        assert_eq!(complete(&mut entries, &1, cursor, true), None);
        let cursor = entries.get_mut(&1).unwrap().checkout().unwrap();
        assert_eq!(close(&mut entries, &1), None);
        assert_eq!(complete(&mut entries, &1, cursor, true), Some("cursor"));
        assert!(entries.is_empty());
    }
}
