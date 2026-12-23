//! BSON scalar registrations and document-oriented wrappers.

use rquickjs::{
    function::{Rest, This},
    object::{Accessor, Filter},
    Atom, Coerced, Ctx, Error, Function, Object, Result, Value,
};

use super::{
    argument, bson_error, call, class, constructor, describe, js_string, method, nullish, option, show, static_method,
    tagged,
};
use crate::{
    errors::{validate_argument, ArgumentType as Arg},
    js::Builtin,
};

mod date;
pub(crate) mod decimal;
pub(crate) mod number;
pub(crate) mod object_id;

fn register_boundary<'js>(bson: &Object<'js>, name: &'static str, key: &'static str) -> Result<()> {
    let prototype = Object::new(bson.ctx().clone())?;
    let ctor = class(bson, name, 0, prototype.clone(), |ctx: Ctx<'js>| Object::new(ctx))?;
    describe(&prototype, name, move || format!("{name}()"))?;
    method(&prototype, "toExtendedJSON", 0, move |ctx: Ctx<'js>| tagged(&ctx, key, 1))?;
    static_method(&ctor, "toBSON", 0, move |ctx: Ctx<'js>| constructor(&ctx, name)?.construct::<_, Object>(()))?;
    Ok(())
}

fn bson_regex<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let pattern = argument(&ctx, &args, 0);
    let Some(pattern_string) = pattern.as_string() else {
        let message = if nullish(&pattern) {
            let value = if pattern.is_null() { "null" } else { "undefined" };
            format!("Cannot read properties of {value} (reading 'indexOf')")
        } else {
            "e.indexOf is not a function".into()
        };
        return Err(rquickjs::Exception::throw_type(&ctx, &message));
    };
    let options = argument(&ctx, &args, 1);
    let mut flags: Vec<_> = if nullish(&options) { Vec::new() } else { js_string(&ctx, options)?.chars().collect() };
    flags.sort_unstable();
    let options: String = flags.iter().collect();
    let pattern_text = pattern_string.to_string()?;
    if pattern_text.contains('\0') || options.contains('\0') {
        let (kind, input) = if pattern_text.contains('\0') {
            ("patterns", pattern)
        } else {
            ("options", rquickjs::String::from_str(ctx.clone(), &options)?.into_value())
        };
        let json: Object = Builtin::JSON.get(&ctx)?;
        let text: Coerced<String> = call(&json, "stringify", (input,))?;
        return Err(bson_error(&ctx, format!("BSON Regex {kind} cannot contain null bytes, found: {}", text.0)));
    }
    for flag in flags {
        if !"imxlsu".contains(flag) {
            return Err(bson_error(&ctx, format!("The regular expression option [{flag}] is not supported")));
        }
    }
    let regex = Object::new(ctx)?;
    regex.set("pattern", pattern)?;
    regex.set("options", options)?;
    Ok(regex)
}

fn register_regex<'js>(bson: &Object<'js>) -> Result<()> {
    let prototype = Object::new(bson.ctx().clone())?;
    let ctor = class(bson, "BSONRegExp", 2, prototype.clone(), bson_regex)?;
    static_method(&ctor, "parseOptions", 1, |ctx: Ctx<'js>, Rest(args)| -> Result<String> {
        let flags = argument(&ctx, &args, 0);
        if !flags.get::<Coerced<bool>>()?.0 {
            return Ok(String::new());
        }
        let flags =
            flags.as_string().ok_or_else(|| rquickjs::Exception::throw_type(&ctx, "e.split is not a function"))?;
        let mut flags: Vec<_> = flags.to_string()?.chars().collect();
        flags.sort_unstable();
        Ok(flags.into_iter().collect::<String>())
    })?;
    describe(&prototype, "BSONRegExp", |This(regex): This<Object<'js>>, Rest(args)| {
        let ctx = regex.ctx();
        let opts = argument(ctx, &args, 1);
        let pattern = show(ctx, js_string(ctx, regex.get("pattern")?)?, &opts)?;
        let options = show(ctx, js_string(ctx, regex.get("options")?)?, &opts)?;
        Ok::<_, Error>(format!("BSONRegExp({pattern}, {options})"))
    })?;
    method(&prototype, "toExtendedJSON", 1, |This(regex): This<Object<'js>>, Rest(args)| {
        let ctx = regex.ctx();
        let opts = argument(ctx, &args, 0);
        let pattern: Value = regex.get("pattern")?;
        let flags: Value = regex.get("options")?;
        if option(&opts, "legacy")? {
            let out = tagged(ctx, "$regex", pattern)?;
            out.set("$options", flags)?;
            Ok(out)
        } else {
            let re = tagged(ctx, "pattern", pattern)?;
            re.set("options", flags)?;
            tagged(ctx, "$regularExpression", re)
        }
    })?;
    Ok(())
}

fn register_symbol<'js>(bson: &Object<'js>) -> Result<()> {
    let prototype = Object::new(bson.ctx().clone())?;
    class(bson, "BSONSymbol", 1, prototype.clone(), |ctx: Ctx<'js>, Rest(args)| {
        tagged(&ctx, "value", argument(&ctx, &args, 0))
    })?;
    describe(&prototype, "BSONSymbol", |This(symbol): This<Object<'js>>, Rest(args)| {
        let ctx = symbol.ctx();
        Ok::<_, Error>(format!(
            "BSONSymbol({})",
            show(ctx, symbol.get::<_, Value>("value")?, &argument(ctx, &args, 1))?
        ))
    })?;
    for name in ["valueOf", "toString", "toJSON"] {
        method(&prototype, name, 0, number::number_value)?;
    }
    method(&prototype, "toExtendedJSON", 0, |This(symbol): This<Object<'js>>| {
        tagged(symbol.ctx(), "$symbol", symbol.get::<_, Value>("value")?)
    })?;
    Ok(())
}

fn new_code<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let code = argument(&ctx, &args, 0);
    let scope = argument(&ctx, &args, 1);
    validate_argument(&code, &[Arg::String, Arg::Function, Arg::Undefined], 0, "Code")?;
    validate_argument(&scope, &[Arg::Object, Arg::Undefined], 1, "Code")?;
    let code = if code.is_undefined() {
        String::new()
    } else if let Some(receiver) = code.as_object() {
        call(receiver, "toString", ())?
    } else {
        code.get()?
    };
    let object = tagged(&ctx, "code", code)?;
    object.set("scope", if scope.is_undefined() { Value::new_null(ctx) } else { scope })?;
    Ok(object)
}

fn code_json<'js>(This(code): This<Object<'js>>, extended: bool) -> Result<Object<'js>> {
    let key = if extended { "$code" } else { "code" };
    let out = tagged(code.ctx(), key, code.get::<_, Value>("code")?)?;
    let scope: Value = code.get("scope")?;
    if (extended && scope.get::<Coerced<bool>>()?.0) || (!extended && !nullish(&scope)) {
        out.set(if extended { "$scope" } else { "scope" }, scope)?;
    }
    Ok(out)
}

fn register_code<'js>(bson: &Object<'js>) -> Result<()> {
    let prototype = Object::new(bson.ctx().clone())?;
    class(bson, "Code", 0, prototype.clone(), new_code)?;
    describe(&prototype, "Code", |This(code): This<Object<'js>>, Rest(args)| {
        let ctx = code.ctx();
        let opts = argument(ctx, &args, 1);
        let text = show(ctx, js_string(ctx, code.get("code")?)?, &opts)?;
        let scope: Value = code.get("scope")?;
        let scope = if nullish(&scope) { String::new() } else { format!(", {}", show(ctx, scope, &opts)?) };
        Ok::<_, Error>(format!("Code({text}{scope})"))
    })?;
    method(&prototype, "toJSON", 0, |this| code_json(this, false))?;
    method(&prototype, "toExtendedJSON", 0, |this| code_json(this, true))?;
    Ok(())
}

fn dbref<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let mut collection = argument(&ctx, &args, 0);
    let id = argument(&ctx, &args, 1);
    let mut db = argument(&ctx, &args, 2);
    let fields = argument(&ctx, &args, 3);
    validate_argument(&collection, &[Arg::String], 0, "DBRef")?;
    if id.is_undefined() {
        return Err(crate::errors::invalid(&ctx, "Missing required argument at position 1 (DBRef)"));
    }
    validate_argument(&db, &[Arg::String, Arg::Undefined], 2, "DBRef")?;
    validate_argument(&fields, &[Arg::Object, Arg::Undefined], 3, "DBRef")?;
    let name = js_string(&ctx, collection.clone())?;
    if let Some((database, coll)) = name.split_once('.').filter(|(_, coll)| !coll.contains('.')) {
        db = rquickjs::String::from_str(ctx.clone(), database)?.into_value();
        collection = rquickjs::String::from_str(ctx.clone(), coll)?.into_value();
    }
    let out = tagged(&ctx, "collection", collection)?;
    out.set("oid", id)?;
    out.set("db", db)?;
    out.set("fields", if fields.get::<Coerced<bool>>()?.0 { fields } else { Object::new(ctx)?.into_value() })?;
    Ok(out)
}

fn dbref_json<'js>(This(object): This<Object<'js>>, extended: bool) -> Result<Object<'js>> {
    let ctx = object.ctx();
    let out = tagged(ctx, "$ref", object.get::<_, Value>("collection")?)?;
    out.set("$id", object.get::<_, Value>("oid")?)?;
    let db: Value = object.get("db")?;
    let object_class: Object = Builtin::Object.get(ctx)?;
    if extended && db.get::<Coerced<bool>>()?.0 {
        out.set("$db", db.clone())?;
    }
    call::<Value>(&object_class, "assign", (out.clone(), object.get::<_, Value>("fields")?))?;
    if !extended && !nullish(&db) {
        out.set("$db", db)?;
    }
    Ok(out)
}

fn register_dbref<'js>(bson: &Object<'js>) -> Result<()> {
    let proto = Object::new(bson.ctx().clone())?;
    class(bson, "DBRef", 4, proto.clone(), dbref)?;
    proto.prop(
        "namespace",
        Accessor::from(|This(value): This<Object<'js>>| value.get::<_, Value>("collection"))
            .set(|This(value): This<Object<'js>>, field: Value<'js>| value.set("collection", field))
            .configurable(),
    )?;
    describe(&proto, "DBRef", |This(reference): This<Object<'js>>, Rest(args)| {
        let ctx = reference.ctx();
        let opts = argument(ctx, &args, 1);
        let collection = show(ctx, js_string(ctx, reference.get("collection")?)?, &opts)?;
        let id = show(ctx, reference.get::<_, Value>("oid")?, &opts)?;
        let mut components = vec![collection, id];
        let db: Value = reference.get("db")?;
        if db.get::<Coerced<bool>>()?.0 {
            components.push(show(ctx, js_string(ctx, db)?, &opts)?);
        }
        if let Some(fields) = reference.get::<_, Value>("fields")?.into_object() {
            if fields.own_keys::<Atom>(Filter::new().string().enum_only()).next().is_some() {
                components.push(show(ctx, fields, &opts)?);
            }
        }
        Ok::<_, Error>(format!("DBRef({})", components.join(", ")))
    })?;
    method(&proto, "toJSON", 0, |this| dbref_json(this, false))?;
    method(&proto, "toExtendedJSON", 0, |this| dbref_json(this, true))?;
    Ok(())
}

pub(crate) fn register(bson: &Object<'_>) -> Result<()> {
    object_id::register(bson)?;
    number::register(bson)?;
    decimal::register(bson)?;
    register_boundary(bson, "MinKey", "$minKey")?;
    register_boundary(bson, "MaxKey", "$maxKey")?;
    register_regex(bson)?;
    register_symbol(bson)?;
    register_code(bson)?;
    register_dbref(bson)?;
    Ok(())
}

pub(super) fn iso_date<'js>(ctx: &Ctx<'js>) -> Result<Function<'js>> {
    let function =
        Function::new(ctx.clone(), date::iso_date)?.with_name("ISODate")?.with_length(1)?.with_constructor(true);
    let prototype = Object::new(ctx.clone())?;
    prototype.prop("constructor", rquickjs::object::Property::from(function.clone()).writable().configurable())?;
    function.prop("prototype", rquickjs::object::Property::from(prototype).writable())?;
    Ok(function)
}
