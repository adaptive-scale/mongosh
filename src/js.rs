//! Operations shared by the shell bindings at the QuickJS boundary.

use rquickjs::{
    function::{Args, Flat, IntoArgs, IntoJsFunc, This},
    object::Property,
    qjs,
    runtime::UserDataGuard,
    Array, Atom, Coerced, Constructor, Ctx, Error, Exception, FromJs, Function, IntoJs, JsLifetime, Object, Result,
    Symbol, Value,
};

pub(crate) mod properties;
pub(crate) mod stack;

#[derive(Clone, Copy)]
pub(crate) enum ShellSymbol {
    Printable,
    ApiType,
    Inspect,
}

impl ShellSymbol {
    pub(crate) fn get<'js>(self, ctx: &Ctx<'js>) -> Result<Symbol<'js>> {
        let name = match self {
            Self::Printable => "asPrintable",
            Self::ApiType => "shellApiType",
            Self::Inspect => "inspectCustom",
        };
        crate::engine::msh(ctx).get::<_, Object>("symbols")?.get(name)
    }
}

/// Keep a value for the lifetime of the context, out of reach of scripts.
pub(crate) fn install<'js, T>(ctx: &Ctx<'js>, state: T) -> Result<()>
where
    T: JsLifetime<'js>,
    T::Changed<'static>: 'static,
{
    let previous = ctx.store_userdata(state).map_err(|_| Error::Unknown)?;
    debug_assert!(previous.is_none(), "shell state is installed once");
    Ok(())
}

/// Read a value that was stored with `install` at startup.
pub(crate) fn state<'a, 'js, T>(ctx: &'a Ctx<'js>) -> UserDataGuard<'a, T>
where
    T: JsLifetime<'js>,
    T::Changed<'static>: 'static,
{
    ctx.userdata().expect("shell state is installed at startup")
}

/// Captured engine intrinsics for operations that must survive replacement of
/// globals by user scripts.
pub(crate) struct Intrinsics<'js>(Object<'js>);

impl<'js> Intrinsics<'js> {
    pub(crate) fn get(ctx: &Ctx<'js>) -> Result<Self> {
        crate::engine::msh(ctx).get("intrinsics").map(Self)
    }

    pub(crate) fn date(&self) -> Result<Constructor<'js>> {
        self.0.get("Date")
    }

    pub(crate) fn regexp(&self) -> Result<Constructor<'js>> {
        self.0.get("RegExp")
    }

    pub(crate) fn server_regexp<T: FromJs<'js>>(&self) -> Result<T> {
        self.0.get("serverRegExp")
    }

    pub(crate) fn map<T: FromJs<'js>>(&self) -> Result<T> {
        self.0.get("Map")
    }

    pub(crate) fn map_entries(&self) -> Result<Function<'js>> {
        self.0.get("mapEntries")
    }

    pub(crate) fn object_prototype(&self) -> Result<Object<'js>> {
        self.0.get("objectPrototype")
    }

    pub(crate) fn has_own_property(&self, object: Object<'js>, key: &str) -> Result<bool> {
        self.0.get::<_, Function>("objectHasOwnProperty")?.call((This(object), key))
    }

    pub(crate) fn prototype_of(&self, object: Object<'js>) -> Result<Option<Object<'js>>> {
        self.prototype_getter()?.call((object,))
    }

    pub(crate) fn prototype_getter(&self) -> Result<Function<'js>> {
        self.0.get("objectGetPrototypeOf")
    }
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
    ($proto:expr, $help:expr; $($name:literal($length:literal) => $func:expr $(, $description:literal)?;)+) => {
        $(
            $crate::js::method($proto, $name, $length, $func)?;
            $($help.set($name, $description)?;)?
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
    unsafe { qjs::JS_IsStrictEqual(left.ctx().as_raw().as_ptr(), left.as_raw(), right.as_raw()) }
}

pub(crate) fn instance_of<'js>(value: &Object<'js>, class: &Object<'js>) -> Result<bool> {
    // Both handles belong to this context. QuickJS leaves an exception
    // pending when Symbol.hasInstance throws.
    let result = unsafe { qjs::JS_IsInstanceOf(value.ctx().as_raw().as_ptr(), value.as_raw(), class.as_raw()) };
    if result < 0 {
        Err(Error::Exception)
    } else {
        Ok(result != 0)
    }
}

pub(crate) fn assign<'js>(ctx: &Ctx<'js>, args: impl IntoArgs<'js>) -> Result<Object<'js>> {
    Intrinsics::get(ctx)?.0.get::<_, Function>("objectAssign")?.call((Flat(args),))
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
    let keys: Array = call(&ctx.globals().get("Reflect")?, "ownKeys", (input.clone(),))?;
    for key in keys.iter::<Value>() {
        let key = key?;
        if key.as_string().and_then(|key| key.to_string().ok()).is_some_and(|key| names.contains(&key.as_str())) {
            continue;
        }
        if properties::own_property(input, &key)?.is_some_and(|property| property.enumerable) {
            let atom = Atom::from_value(ctx.clone(), &key)?;
            let value = input.get::<_, Value>(atom.clone())?;
            output.prop(atom, Property::from(value).writable().enumerable().configurable())?;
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
    let then = match object.get::<_, Value>("then") {
        Ok(then) => then.into_function(),
        Err(Error::Exception) if !callback => {
            let _ = ctx.catch();
            return Ok(value);
        }
        Err(error) => return Err(error),
    };
    let Some(then) = then else { return Ok(value) };
    let thenable = if callback {
        let function: Object = ctx.globals().get("Function")?;
        let prototype: Object = function.get("prototype")?;
        let bind: Function = prototype.get("bind")?;
        let bound: Function = bind.call((This(then), value))?;
        object!(&ctx; "then" => bound).into_value()
    } else {
        value
    };
    call(&ctx.globals().get("Promise")?, "resolve", (thenable,))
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
