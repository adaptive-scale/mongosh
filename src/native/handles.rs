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
