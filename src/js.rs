//! Operations shared by the shell bindings at the QuickJS boundary.

use rquickjs::{
    function::{Args, Flat, FromParam, IntoArgs, IntoJsFunc, ParamRequirement, ParamsAccessor, This},
    object::Property,
    qjs,
    runtime::UserDataGuard,
    Array, Atom, Coerced, Constructor, Ctx, Error, Exception, FromJs, Function, IntoAtom, IntoJs, Object, Result,
    Symbol, TypedArray, Value,
};

pub(crate) mod continuation;
mod exceptions;
pub(crate) mod number;
pub(crate) mod properties;
pub(crate) mod stack;
mod state;
pub(crate) mod text;

pub(crate) use exceptions::{if_ok, recover, throw_error, throw_range_error, thrown_value, unless_thrown};
pub(crate) use state::{install, js_state, native_class, state, try_state};

#[derive(Clone, Copy)]
pub(crate) enum ShellSymbol {
    Printable,
    ApiType,
    Inspect,
}

impl ShellSymbol {
    pub(crate) fn get<'js>(self, ctx: &Ctx<'js>) -> Symbol<'js> {
        Intrinsics::get(ctx).symbols[self as usize].clone()
    }
}

macro_rules! builtins {
    ($($name:ident),+ $(,)?) => {
        /// A built-in object as it was before any script ran.
        #[derive(Clone, Copy)]
        #[allow(clippy::upper_case_acronyms, reason = "these are the JavaScript names")]
        pub(crate) enum Builtin {
            $($name,)+
        }

        impl Builtin {
            const NAMES: &'static [&'static str] = &[$(stringify!($name),)+];
        }
    };
}

builtins! {
    Array, ArrayBuffer, BigInt, Date, Error, Function, JSON, Map, Number, Object, Promise, RangeError, Reflect,
    RegExp, Set, String, Symbol, TypeError, Uint8Array, WeakMap, WeakSet,
}

impl Builtin {
    /// Read the captured object, usually as an `Object`, `Function` or `Constructor`.
    pub(crate) fn get<'js, T: FromJs<'js>>(self, ctx: &Ctx<'js>) -> Result<T> {
        Intrinsics::get(ctx).builtins[self as usize].get()
    }

    pub(crate) fn construct<'js, T: FromJs<'js>>(self, ctx: &Ctx<'js>, args: impl IntoArgs<'js>) -> Result<T> {
        self.get::<Constructor>(ctx)?.construct(args)
    }
}

/// Engine objects and methods for operations that must survive replacement of
/// globals by user scripts.
pub(crate) struct Intrinsics<'js> {
    builtins: Vec<Value<'js>>,
    symbols: Vec<Symbol<'js>>,
    pub(crate) object_prototype: Object<'js>,
    pub(crate) prototype_getter: Function<'js>,
    pub(crate) map_entries: Function<'js>,
    /// The class of regular expressions in server replies.
    pub(crate) server_regexp: Constructor<'js>,
    has_own_property: Function<'js>,
    assign: Function<'js>,
}

js_state!(Intrinsics);

impl<'js> Intrinsics<'js> {
    pub(crate) fn capture(ctx: &Ctx<'js>) -> Result<()> {
        let global = ctx.globals();
        let object: Object = global.get("Object")?;
        let object_prototype: Object = object.get("prototype")?;
        let symbol: Object = global.get("Symbol")?;
        let symbols = ["@@mongosh.asPrintable", "@@mongosh.shellApiType", "nodejs.util.inspect.custom"];
        install(
            ctx,
            Self {
                builtins: Builtin::NAMES.iter().map(|&name| global.get(name)).collect::<Result<_>>()?,
                symbols: symbols.into_iter().map(|key| call(&symbol, "for", (key,))).collect::<Result<_>>()?,
                prototype_getter: object.get("getPrototypeOf")?,
                map_entries: Function::new(ctx.clone(), map_entries)?,
                server_regexp: server_regexp(ctx)?,
                has_own_property: object_prototype.get("hasOwnProperty")?,
                assign: object.get("assign")?,
                object_prototype,
            },
        )
    }

    pub(crate) fn get<'a>(ctx: &'a Ctx<'js>) -> UserDataGuard<'a, Self> {
        state(ctx)
    }

    pub(crate) fn has_own_property(&self, object: Object<'js>, key: &str) -> Result<bool> {
        self.has_own_property.call((This(object), key))
    }

    pub(crate) fn prototype_of(&self, object: Object<'js>) -> Result<Option<Object<'js>>> {
        self.prototype_getter.call((object,))
    }
}

fn map_entries<'js>(ctx: Ctx<'js>, map: Object<'js>) -> Result<Array<'js>> {
    let iterator: Value = call(&map, "entries", ())?;
    call(&Builtin::Array.get(&ctx)?, "from", (iterator,))
}

/// BSON regexes behave like RegExp objects from the driver's realm. Keep native
/// regex slots and methods while giving decoded values their own prototype.
fn server_regexp<'js>(ctx: &Ctx<'js>) -> Result<Constructor<'js>> {
    ctx.eval(
        r"
        ((NativeRegExp) => {
            function RegExp(pattern, flags) {
                return Reflect.construct(NativeRegExp, [pattern, flags], new.target || RegExp);
            }
            const descriptors = Object.getOwnPropertyDescriptors(NativeRegExp.prototype);
            delete descriptors.constructor;
            Object.defineProperties(RegExp.prototype, descriptors);
            return RegExp;
        })(RegExp)
    ",
    )
}

/// Build an object in property insertion order.
macro_rules! object {
    ($ctx:expr; $($key:expr => $value:expr),* $(,)?) => {{
        let object = ::rquickjs::Object::new($ctx.clone())?;
        $(object.set($key, $value)?;)*
        object
    }};
}
pub(crate) use object;

/// `JSON.stringify` as it was before any script ran, with `undefined` as text.
pub(crate) fn json_string<'js>(ctx: &Ctx<'js>, value: impl IntoJs<'js>) -> Result<String> {
    Ok(call::<Coerced<String>>(&Builtin::JSON.get(ctx)?, "stringify", (value,))?.0)
}

/// Register a JavaScript prototype method with class-method descriptors.
pub(crate) fn method<'js, A, F>(
    prototype: &Object<'js>,
    name: &str,
    length: usize,
    function: F,
) -> Result<Function<'js>>
where
    F: IntoJsFunc<'js, A> + 'js,
{
    let function = crate::session_log::Logged::new(name, function);
    let function = Function::new(prototype.ctx().clone(), function)?.with_name(name)?.with_length(length)?;
    prototype.prop(name, Property::from(function.clone()).writable().configurable())?;
    Ok(function)
}

pub(crate) fn constructor<'js, A, F>(
    prototype: Object<'js>,
    name: &str,
    length: usize,
    function: F,
) -> Result<Function<'js>>
where
    F: IntoJsFunc<'js, A> + 'js,
{
    let ctx = prototype.ctx().clone();
    Constructor::new_prototype(&ctx, prototype, function)?.into_inner().with_name(name)?.with_length(length)
}

macro_rules! methods {
    (in $class:expr; $($name:literal($length:literal) => $func:expr $(, $description:expr)?;)+) => {
        $(
            $crate::js::method(&$class.proto, $name, $length, $func)?;
            $($class.describe($name, $description);)?
        )+
    };
    ($proto:expr; $($name:literal($length:literal) => $func:expr;)+) => {
        $($crate::js::method($proto, $name, $length, $func)?;)+
    };
}
pub(crate) use methods;

pub(crate) fn call<'js, T: FromJs<'js>>(receiver: &Object<'js>, name: &str, args: impl IntoArgs<'js>) -> Result<T> {
    receiver.get::<_, Function>(name)?.call((This(receiver.clone()), Flat(args)))
}

pub(crate) fn call_array<'js>(
    function: &Function<'js>,
    values: &Array<'js>,
    start: usize,
    receiver: Option<Object<'js>>,
) -> Result<()> {
    let length = values.len();
    let mut args = Args::new(function.ctx().clone(), length.saturating_sub(start));
    if let Some(receiver) = receiver {
        args.this(receiver)?;
    }
    for index in start..length {
        args.push_arg(values.get::<Value>(index)?)?;
    }
    function.call_arg(args)
}

pub(crate) fn argument<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], index: usize) -> Value<'js> {
    args.get(index).cloned().unwrap_or_else(|| Value::new_undefined(ctx.clone()))
}

/// A parameter that is `undefined` when a script leaves it out.
pub(crate) struct Param<'js>(pub Value<'js>);

impl<'js> Param<'js> {
    pub(crate) fn missing(ctx: &Ctx<'js>) -> Self {
        Self(Value::new_undefined(ctx.clone()))
    }
}

impl<'js> FromParam<'js> for Param<'js> {
    fn param_requirement() -> ParamRequirement {
        ParamRequirement::optional()
    }

    fn from_param<'a>(params: &mut ParamsAccessor<'a, 'js>) -> Result<Self> {
        Ok(if params.is_empty() { Self::missing(params.ctx()) } else { Self(params.arg()) })
    }
}

/// Read a property from a shell document. Primitive arguments contribute no fields.
pub(crate) fn property<'js, T: FromJs<'js>>(value: &Value<'js>, key: &str) -> Result<T> {
    match value.as_object() {
        Some(object) => object.get(key),
        None => T::from_js(value.ctx(), Value::new_undefined(value.ctx().clone())),
    }
}

/// Define a writable, configurable internal field without exposing it in enumeration.
pub(crate) fn hidden<'js>(object: &Object<'js>, name: &str, value: impl IntoJs<'js>) -> Result<()> {
    object.prop(name, Property::from(value).writable().configurable())
}

/// Give an object a property, also where its prototype has a setter or a
/// read-only property of that name.
pub(crate) fn define<'js>(object: &Object<'js>, key: impl IntoAtom<'js>, value: impl IntoJs<'js>) -> Result<()> {
    object.prop(key, Property::from(value).writable().enumerable().configurable())
}

pub(crate) fn array<'js>(ctx: &Ctx<'js>, values: impl IntoIterator<Item = impl IntoJs<'js>>) -> Result<Array<'js>> {
    let array = Array::new(ctx.clone())?;
    for (index, value) in values.into_iter().enumerate() {
        array.set(index, value)?;
    }
    Ok(array)
}

pub(crate) fn constructor_prototype<'js>(ctx: &Ctx<'js>, receiver: &Value<'js>) -> Result<Object<'js>> {
    receiver
        .as_function()
        .ok_or_else(|| Exception::throw_type(ctx, "class constructors must be invoked with 'new'"))?
        .get("prototype")
}

/// Preserve a truthy argument and use a fresh object for omitted or falsey options.
pub(crate) fn object_or_empty<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> Result<Value<'js>> {
    if truthy(&value)? {
        Ok(value)
    } else {
        Ok(Object::new(ctx.clone())?.into_value())
    }
}

pub(crate) fn set_defined<'js>(object: &Object<'js>, key: &str, value: Value<'js>) -> Result<()> {
    if !value.is_undefined() {
        object.set(key, value)?;
    }
    Ok(())
}

pub(crate) fn truthy(value: &Value<'_>) -> Result<bool> {
    Ok(value.get::<Coerced<bool>>()?.0)
}

pub(crate) fn nullish(value: &Value<'_>) -> bool {
    value.is_null() || value.is_undefined()
}

pub(crate) fn typeof_name(value: &Value<'_>) -> &'static str {
    if value.is_number() {
        "number"
    } else if value.is_function() {
        "function"
    } else if value.is_object() || value.is_null() {
        "object"
    } else if value.is_bool() {
        "boolean"
    } else if value.is_big_int() {
        "bigint"
    } else {
        value.type_name()
    }
}

pub(crate) fn strict_equal<'js>(left: &Value<'js>, right: &Value<'js>) -> bool {
    // Rust Value equality compares handles. QuickJS compares string and
    // number values while retaining identity comparisons for JS objects.
    // SAFETY: both values belong to this context, and the call only reads them.
    unsafe { qjs::JS_IsStrictEqual(left.ctx().as_raw().as_ptr(), left.as_raw(), right.as_raw()) }
}

/// Copy the bytes of an array. A detached array has none.
pub(crate) fn bytes(array: &TypedArray<'_, u8>) -> Vec<u8> {
    // SAFETY: the array stays alive during the copy, and no JavaScript runs
    // that could detach or resize its buffer.
    unsafe { array.as_bytes() }.unwrap_or_default().to_vec()
}

/// The length of an array, whatever a script made of its `length` property.
pub(crate) fn byte_length(array: &TypedArray<'_, u8>) -> usize {
    // SAFETY: the bytes are only borrowed to count them.
    unsafe { array.as_bytes() }.map_or(0, <[u8]>::len)
}

pub(crate) fn instance_of<'js>(value: &Object<'js>, class: &Object<'js>) -> Result<bool> {
    // SAFETY: both handles belong to this context. QuickJS leaves an exception
    // pending when Symbol.hasInstance throws.
    let result = unsafe { qjs::JS_IsInstanceOf(value.ctx().as_raw().as_ptr(), value.as_raw(), class.as_raw()) };
    if result < 0 {
        Err(Error::Exception)
    } else {
        Ok(result != 0)
    }
}

/// The engine's own name for the class of an object. Scripts cannot change it.
pub(crate) fn class_name(value: &Value<'_>) -> Option<String> {
    let ctx = value.ctx();
    let raw = ctx.as_raw().as_ptr();
    // SAFETY: the value is alive. The atom and the string made from it are owned here.
    let name = unsafe {
        let id = qjs::JS_GetClassID(value.as_raw());
        let atom = qjs::JS_GetClassName(qjs::JS_GetRuntime(raw), id);
        if atom == qjs::JS_ATOM_NULL {
            return None;
        }
        let name = Value::from_raw(ctx.clone(), qjs::JS_AtomToString(raw, atom));
        qjs::JS_FreeAtom(raw, atom);
        name
    };
    name.get().ok()
}

pub(crate) fn assign<'js>(ctx: &Ctx<'js>, args: impl IntoArgs<'js>) -> Result<Object<'js>> {
    Intrinsics::get(ctx).assign.clone().call((Flat(args),))
}

/// A new object with the own properties of a value.
pub(crate) fn clone_object<'js>(ctx: &Ctx<'js>, value: impl IntoJs<'js>) -> Result<Object<'js>> {
    assign(ctx, (Object::new(ctx.clone())?, value))
}

/// Copy the named properties, including the undefined ones.
pub(crate) fn copy<'js>(from: &Object<'js>, to: &Object<'js>, names: &[&str]) -> Result<()> {
    names.iter().try_for_each(|name| to.set(*name, from.get::<_, Value>(*name)?))
}

/// Copy the defined values of the specified options, reading each getter once.
pub(crate) fn pick<'js>(ctx: &Ctx<'js>, input: Value<'js>, names: &[&str]) -> Result<Object<'js>> {
    let output = Object::new(ctx.clone())?;
    if let Some(input) = input.as_object().filter(|_| !input.is_function()) {
        for &name in names {
            let value: Value = input.get(name)?;
            set_defined(&output, name, value)?;
        }
    }
    Ok(output)
}

/// Implement object rest using real property keys, including symbols.
pub(crate) fn without<'js>(input: &Object<'js>, names: &[&str]) -> Result<Object<'js>> {
    let ctx = input.ctx();
    let output = Object::new(ctx.clone())?;
    let keys: Array = call(&Builtin::Reflect.get(ctx)?, "ownKeys", (input.clone(),))?;
    for key in keys.iter::<Value>() {
        let key = key?;
        if key.as_string().and_then(|key| key.to_string().ok()).is_some_and(|key| names.contains(&key.as_str())) {
            continue;
        }
        if properties::own_property(input, &key)?.is_some_and(|property| property.enumerable) {
            let atom = Atom::from_value(ctx.clone(), &key)?;
            let value = input.get::<_, Value>(atom.clone())?;
            define(&output, atom, value)?;
        }
    }
    Ok(output)
}

/// Complete a top-level input using mongosh's thenable probe. A throwing
/// probe leaves the value available to the formatter.
pub(crate) fn completion_value<'js>(value: Value<'js>) -> Result<Value<'js>> {
    resolve_thenable(value, false)
}

/// Callback results stay synchronous unless a callable then was found. Keep
/// the first getter result when handing a custom thenable to the job queue.
pub(crate) fn callback_value<'js>(value: Value<'js>) -> Result<Value<'js>> {
    resolve_thenable(value, true)
}

fn resolve_thenable<'js>(value: Value<'js>, callback: bool) -> Result<Value<'js>> {
    if callback && value.is_promise() {
        return Ok(value);
    }
    let Some(object) = value.as_object() else { return Ok(value) };
    let ctx = value.ctx().clone();
    let then = object.get::<_, Value>("then");
    let then = if callback { Some(then?) } else { unless_thrown(&ctx, then)? };
    let Some(then) = then.and_then(Value::into_function) else { return Ok(value) };
    let thenable = if callback {
        let function: Object = Builtin::Function.get(&ctx)?;
        let prototype: Object = function.get("prototype")?;
        let bind: Function = prototype.get("bind")?;
        let bound: Function = bind.call((This(then), value))?;
        object!(&ctx; "then" => bound).into_value()
    } else {
        value
    };
    call(&Builtin::Promise.get(&ctx)?, "resolve", (thenable,))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rquickjs::{Context, Runtime};

    #[test]
    fn object_rest_preserves_symbols_even_when_their_description_is_excluded() {
        let runtime = Runtime::new().unwrap();
        let context = Context::full(&runtime).unwrap();
        context.with(|ctx| {
            Intrinsics::capture(&ctx).unwrap();
            let source: Object = ctx
                .eval(
                    "Object.defineProperty({
                        get explain() { throw 'excluded'; },
                        get [Symbol.for('explain')]() { return this.value; },
                        value: 3,
                        ['__proto__']: 5
                    }, 'hidden', { get() { throw 'non-enumerable'; } })",
                )
                .unwrap();
            let rest = without(&source, &["explain"]).unwrap();
            ctx.globals().set("rest", rest).unwrap();
            assert!(ctx
                .eval::<bool, _>(
                    "rest[Symbol.for('explain')] === 3 && rest.__proto__ === 5 &&
                        !Object.hasOwn(rest, 'explain') && !Object.hasOwn(rest, 'hidden')"
                )
                .unwrap());
        });
    }
    #[test]
    fn resolves_thenables_without_reading_the_getter_twice() {
        let engine = crate::engine::Engine::new().unwrap();
        engine.context().with(|ctx| {
            let input: Value = ctx
                .eval("({ reads: 0, get then() { ++this.reads; return function(resolve) { resolve(this.reads); }; } })")
                .unwrap();
            let pending = callback_value(input).unwrap().into_promise().unwrap();
            assert!(crate::scheduler::run_job(&ctx));
            assert_eq!(pending.result::<u32>().unwrap().unwrap(), 1);
        });
    }
}
