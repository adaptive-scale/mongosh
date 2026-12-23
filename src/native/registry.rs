use std::{
    collections::{hash_map::Entry, HashMap},
    hash::Hash,
};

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
                    let id = crate::js::number::to_u32(number);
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
handle!(SessionId, "session");

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct CursorId {
    pub(super) client: ClientId,
    pub(super) id: u32,
}

#[cfg(test)]
impl ClientId {
    pub(crate) fn unregistered() -> Self {
        Self(1)
    }
}

#[cfg(test)]
impl SessionId {
    pub(crate) fn unregistered() -> Self {
        Self(1)
    }
}

#[cfg(test)]
impl CursorId {
    pub(crate) fn unregistered() -> Self {
        Self { client: ClientId::unregistered(), id: 1 }
    }
}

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

// Driver calls may run JavaScript after checking out a resource. Reserving
// its key lets nested operations request close without holding a driver lock.
enum Slot<T> {
    Available(T),
    InFlight,
    Closing,
}

pub(super) enum Completion {
    Restore,
    Release,
}

pub(super) struct Registry<K, T>(HashMap<K, Slot<T>>);

impl<K, T> Default for Registry<K, T> {
    fn default() -> Self {
        Self(HashMap::new())
    }
}

impl<K: Copy + Eq + Hash, T> Registry<K, T> {
    pub(super) fn insert(&mut self, key: K, value: T) {
        let previous = self.0.insert(key, Slot::Available(value));
        debug_assert!(previous.is_none(), "driver handle reused");
    }

    pub(super) fn get(&self, key: K) -> Option<&T> {
        match self.0.get(&key)? {
            Slot::Available(value) => Some(value),
            Slot::InFlight | Slot::Closing => None,
        }
    }

    pub(super) fn is_active(&self, key: K) -> bool {
        matches!(self.0.get(&key), Some(Slot::Available(_) | Slot::InFlight))
    }

    pub(super) fn checkout(&mut self, key: K) -> Option<T> {
        let slot @ Slot::Available(_) = self.0.get_mut(&key)? else { return None };
        let Slot::Available(value) = std::mem::replace(slot, Slot::InFlight) else { unreachable!() };
        Some(value)
    }

    /// Return the value to release after the registry borrow ends.
    pub(super) fn complete(&mut self, key: K, value: T, completion: Completion) -> Option<T> {
        let Entry::Occupied(mut entry) = self.0.entry(key) else { return Some(value) };
        match entry.get() {
            Slot::InFlight if matches!(completion, Completion::Restore) => {
                *entry.get_mut() = Slot::Available(value);
                None
            }
            Slot::Available(_) => Some(value),
            Slot::InFlight | Slot::Closing => {
                entry.remove();
                Some(value)
            }
        }
    }

    pub(super) fn close(&mut self, key: K) -> Option<T> {
        let Entry::Occupied(mut entry) = self.0.entry(key) else { return None };
        if let Slot::Available(_) = entry.get() {
            let Slot::Available(value) = entry.remove() else { unreachable!() };
            Some(value)
        } else {
            *entry.get_mut() = Slot::Closing;
            None
        }
    }

    pub(super) fn get_mut(&mut self, key: K) -> Option<&mut T> {
        match self.0.get_mut(&key)? {
            Slot::Available(value) => Some(value),
            Slot::InFlight | Slot::Closing => None,
        }
    }

    pub(super) fn available_mut(&mut self) -> impl Iterator<Item = &mut T> {
        self.0.values_mut().filter_map(|slot| match slot {
            Slot::Available(value) => Some(value),
            Slot::InFlight | Slot::Closing => None,
        })
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let mut entries = Registry::default();
        entries.insert(1, "cursor");
        let cursor = entries.checkout(1).unwrap();
        assert_eq!(entries.get(1), None);
        assert_eq!(entries.checkout(1), None);
        assert_eq!(entries.complete(1, cursor, Completion::Restore), None);
        assert_eq!(entries.get(1), Some(&"cursor"));

        let cursor = entries.checkout(1).unwrap();
        assert_eq!(entries.close(1), None);
        assert_eq!(entries.complete(1, cursor, Completion::Restore), Some("cursor"));
        assert!(entries.is_empty());
    }

    #[test]
    fn release_and_close_remove_registry_entries() {
        let mut entries = Registry::default();
        entries.insert(1, "exhausted");
        entries.insert(2, "open");
        let cursor = entries.checkout(1).unwrap();
        assert_eq!(entries.complete(1, cursor, Completion::Release), Some("exhausted"));
        assert_eq!(entries.close(1), None);
        assert_eq!(entries.close(2), Some("open"));
        assert!(entries.is_empty());
    }
}
