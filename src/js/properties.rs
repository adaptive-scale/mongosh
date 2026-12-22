//! Property descriptors and prototype traversal shared by shell tooling.

use std::{collections::HashSet, mem::MaybeUninit};

use rquickjs::{qjs, Error, Function, Object, Result, Value};

use super::Intrinsics;

pub(crate) struct OwnProperty<'js> {
    pub(crate) value: Value<'js>,
    pub(crate) getter: Option<Function<'js>>,
    pub(crate) setter: bool,
    pub(crate) enumerable: bool,
}

pub(crate) fn own_property<'js>(object: &Object<'js>, key: &Value<'js>) -> Result<Option<OwnProperty<'js>>> {
    let ctx = object.ctx();
    let mut buffer = MaybeUninit::uninit();
    let raw = ctx.as_raw().as_ptr();
    // The engine initializes the descriptor only on success. Its values and
    // the temporary atom belong to this context and must each be released once.
    unsafe {
        let atom = qjs::JS_ValueToAtom(raw, key.as_raw());
        if atom == qjs::JS_ATOM_NULL {
            return Err(Error::Exception);
        }
        let status = qjs::JS_GetOwnProperty(raw, buffer.as_mut_ptr(), object.as_raw(), atom);
        qjs::JS_FreeAtom(raw, atom);
        match status {
            0 => Ok(None),
            n if n < 0 => Err(Error::Exception),
            _ => {
                let info = buffer.assume_init();
                Ok(Some(OwnProperty {
                    value: Value::from_raw(ctx.clone(), info.value),
                    getter: Value::from_raw(ctx.clone(), info.getter).into_function(),
                    setter: !Value::from_raw(ctx.clone(), info.setter).is_undefined(),
                    enumerable: info.flags & qjs::JS_PROP_ENUMERABLE as i32 != 0,
                }))
            }
        }
    }
}

pub(crate) fn own_named_property<'js>(object: &Object<'js>, name: &str) -> Result<Option<OwnProperty<'js>>> {
    let key = rquickjs::String::from_str(object.ctx().clone(), name)?;
    own_property(object, key.as_value())
}

/// The object behind any proxies, found without running a trap. None for a revoked proxy.
pub(crate) fn proxy_target<'js>(mut value: Value<'js>) -> Option<Value<'js>> {
    while value.is_proxy() {
        let ctx = value.ctx().clone();
        // QuickJS duplicates the target for the caller without invoking the handler.
        value = unsafe { Value::from_raw(ctx.clone(), qjs::JS_GetProxyTarget(ctx.as_raw().as_ptr(), value.as_raw())) };
        if value.is_exception() {
            ctx.catch();
            return None;
        }
    }
    Some(value)
}

/// Find a property without running a getter or a proxy trap.
pub(crate) fn passive_property<'js>(object: Object<'js>, name: &str) -> Result<Option<OwnProperty<'js>>> {
    for current in PrototypeChain::passive(object)? {
        if let Some(property) = own_named_property(&current?, name)? {
            return Ok(Some(property));
        }
    }
    Ok(None)
}

/// Read a prototype only when the caller asks for it. In particular, a Proxy
/// can trap a prototype lookup even when the caller already found its property.
pub(crate) struct PrototypeChain<'js> {
    current: Option<Object<'js>>,
    seen: HashSet<Object<'js>>,
    get_prototype_of: Function<'js>,
    passive: bool,
}

impl<'js> PrototypeChain<'js> {
    pub(crate) fn new(object: Object<'js>) -> Result<Self> {
        let get_prototype_of = Intrinsics::get(object.ctx()).prototype_getter.clone();
        Ok(Self { current: Some(object), seen: HashSet::new(), get_prototype_of, passive: false })
    }

    /// Visit the target of each proxy, so that reading the chain runs no user code.
    pub(crate) fn passive(object: Object<'js>) -> Result<Self> {
        Ok(Self { passive: true, ..Self::new(object)? })
    }
}

impl<'js> Iterator for PrototypeChain<'js> {
    type Item = Result<Object<'js>>;

    fn next(&mut self) -> Option<Self::Item> {
        let previous = self.current.take()?;
        let current = if self.seen.is_empty() {
            previous
        } else {
            match self.get_prototype_of.call((previous,)) {
                Ok(Some(object)) => object,
                Ok(None) => return None,
                Err(error) => return Some(Err(error)),
            }
        };
        let current =
            if self.passive { proxy_target(current.into_value()).and_then(Value::into_object)? } else { current };
        if !self.seen.insert(current.clone()) {
            return None;
        }
        self.current = Some(current.clone());
        Some(Ok(current))
    }
}
