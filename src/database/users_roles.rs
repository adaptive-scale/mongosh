//! Database-level user, role, and authentication helpers.

use crate::errors;
use crate::errors::{ErrorClass, ErrorCode};
use md5::{Digest, Md5};
use rquickjs::{
    function::{Rest, This},
    object::Property,
    Coerced, Ctx, Exception, Function, Object, Result, Value,
};

use crate::errors::ArgumentType as Arg;

use super::{argument, assign, call, mongo, required, truthy, without, write};
use super::{run_raw, CommandTarget};
use crate::js::object;
use crate::{errors::validate_argument, js::strict_equal, native};

fn create_principal<'js>(
    db: Object<'js>,
    Rest(args): Rest<Value<'js>>,
    method: &str,
    kind: &str,
    fields: &[&str],
) -> Result<Value<'js>> {
    let ctx = db.ctx();
    let principal = argument(ctx, &args, 0);
    validate_argument(&principal, &[Arg::Object], 0, &format!("Database.{method}"))?;
    let principal: Object = principal
        .into_object()
        .ok_or_else(|| Exception::throw_type(ctx, "Cannot convert undefined or null to object"))?;
    for key in fields {
        if principal.get::<_, Value>(*key)?.is_undefined() {
            return Err(crate::errors::invalid(ctx, format!("Missing required property: \"{key}\"")));
        }
    }
    if kind == "user" {
        if db.get::<_, String>("_name")? == "$external" {
            if principal.contains_key("pwd")? {
                return Err(crate::errors::invalid(ctx, "Cannot set password for users on the $external database"));
            }
        } else if principal.get::<_, Value>("pwd")?.is_undefined() {
            return Err(crate::errors::invalid(ctx, "Missing required property: \"pwd\""));
        }
    }
    if principal.get::<_, Coerced<bool>>(method)?.0 {
        return Err(crate::errors::invalid(ctx, format!("Cannot set {method} field in helper method")));
    }
    let command =
        assign(ctx, (object!(ctx; method => principal.get::<_, Value>(kind)?), without(&principal, &[kind])?))?;
    if kind == "user" {
        apply_password_digestor(&command, principal.get(kind)?)?;
    }
    write(&db, command, argument(ctx, &args, 1))
}

fn update_principal<'js>(db: Object<'js>, Rest(args): Rest<Value<'js>>, method: &str) -> Result<Value<'js>> {
    let ctx = db.ctx();
    let user = argument(ctx, &args, 0);
    validate_argument(&user, &[Arg::String], 0, &format!("Database.{method}"))?;
    required(ctx, &args, method, 2)?;
    let command = assign(ctx, (object!(ctx; method => user.clone()), argument(ctx, &args, 1)))?;
    if method == "updateUser" {
        apply_password_digestor(&command, user)?;
    }
    write(&db, command, argument(ctx, &args, 2))
}

fn apply_password_digestor<'js>(command: &Object<'js>, user: Value<'js>) -> Result<()> {
    let ctx = command.ctx();
    let digestor: Value = command.get("passwordDigestor")?;
    command.remove("passwordDigestor")?;
    if digestor.is_undefined() {
        return Ok(());
    }
    let name = digestor.as_string().map(|value| value.to_string()).transpose()?;
    match name.as_deref() {
        Some("server") => command.set("digestPassword", true),
        Some("client") => {
            let password: Value = command.get("pwd")?;
            let Some(password) = password.as_string() else {
                let kind = crate::js::typeof_name(&password);
                return Err(crate::errors::invalid(
                    ctx,
                    format!("User passwords must be of type string. Was given password with type {kind}"),
                ));
            };
            // MongoDB's legacy client-side digest format for SCRAM-SHA-1.
            let mut md5 = Md5::new();
            md5.update(user.get::<Coerced<String>>()?.0);
            md5.update(":mongo:");
            md5.update(password.to_string()?);
            command.set("pwd", hex::encode(md5.finalize()))?;
            command.set("digestPassword", false)
        }
        _ => Err(crate::errors::invalid(
            ctx,
            format!(
                "Invalid field: passwordDigestor must be 'client' or 'server', got {}",
                digestor.get::<Coerced<String>>()?.0
            ),
        )),
    }
}

fn change_password<'js>(This(db): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = db.ctx();
    required(ctx, &args, "changeUserPassword", 2)?;
    let cmd = object!(ctx; "updateUser" => argument(ctx, &args, 0), "pwd" => argument(ctx, &args, 1));
    write(&db, cmd, argument(ctx, &args, 2))
}

fn logout(This(db): This<Object<'_>>) -> Result<Object<'_>> {
    let ctx = db.ctx();
    let status: Object = run_raw(&db, object!(ctx; "connectionStatus" => 1), CommandTarget::Database)?;
    let auth_info: Object = status.get("authInfo")?;
    let users: rquickjs::Array = auth_info.get("authenticatedUsers")?;
    let name: String = db.get("_name")?;
    for user in users.iter::<Object>() {
        if user?.get::<_, String>("db")? == name {
            // Replace the pool so no subsequent operation can use an authenticated socket.
            let clear = Value::new_null(ctx.clone());
            let credentials = object!(ctx; "username" => clear.clone(), "password" => clear.clone(),
                "authSource" => clear.clone(), "authMechanism" => clear);
            call::<()>(&mongo(&db)?, "_reconnect", (credentials,))?;
            return Ok(object!(ctx; "ok" => 1));
        }
    }
    run_raw(&db, object!(ctx; "logout" => 1), CommandTarget::Database)
}

fn prompt(ctx: &Ctx<'_>) -> Result<String> {
    native::password_prompt(ctx, None)
}

fn auth<'js>(This(db): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let ctx = db.ctx();
    let credentials = match args.as_slice() {
        [user] if user.is_string() => object!(ctx; "user" => user.clone(), "pwd" => prompt(ctx)?),
        [doc] => assign(ctx, (Object::new(ctx.clone())?, doc.clone()))?,
        [user, password] => object!(ctx; "user" => user.clone(), "pwd" => password.clone()),
        _ => {
            return Err(crate::errors::invalid(
                ctx,
                "auth expects (username), (username, password), or ({ user: username, pwd: password })",
            ))
        }
    };
    let user: Value = credentials.get("user")?;
    let password: Value = credentials.get("pwd")?;
    let mechanism: Value = credentials.get("mechanism")?;
    if !(truthy(&mechanism)? || truthy(&user)? && truthy(&password)?) {
        return Err(crate::errors::invalid(
            ctx,
            "auth expects user document with at least 'user' and 'pwd' or 'mechanism' fields",
        ));
    }
    if credentials.contains_key("digestPassword")? {
        return Err(errors::coded(
            ctx,
            ErrorClass::MongoshUnimplementedError,
            ErrorCode::NotImplemented,
            "digestPassword is not supported for authentication.",
        ));
    }
    let user = if user.is_undefined() { Value::new_null(ctx.clone()) } else { user };
    let password = if password.is_undefined() { Value::new_null(ctx.clone()) } else { password };
    let rewritten = object!(ctx; "username" => user, "password" => password,
        "authSource" => db.get::<_, Value>("_name")?, "authMechanism" => mechanism);
    call::<Value>(&mongo(&db)?, "_reconnect", (rewritten,))?;
    Ok(object!(ctx; "ok" => 1))
}

fn drop_principal<'js>(db: Object<'js>, Rest(args): Rest<Value<'js>>, method: &str) -> Result<Value<'js>> {
    let ctx = db.ctx();
    let name = argument(ctx, &args, 0);
    validate_argument(&name, &[Arg::String], 0, &format!("Database.{method}"))?;
    let cmd = object!(ctx; method => name);
    write(&db, cmd, argument(ctx, &args, 1))
}

fn drop_all<'js>(db: Object<'js>, Rest(args): Rest<Value<'js>>, method: &str) -> Result<Value<'js>> {
    let ctx = db.ctx();
    let concern = argument(ctx, &args, 0);
    let cmd = object!(ctx; method => 1);
    if truthy(&concern)? {
        cmd.set("writeConcern", concern)?;
    }
    run_raw(&db, cmd, CommandTarget::Database)
}

fn permission_change<'js>(
    db: Object<'js>,
    Rest(args): Rest<Value<'js>>,
    method: &str,
    field: &str,
) -> Result<Value<'js>> {
    let ctx = db.ctx();
    let name = argument(ctx, &args, 0);
    validate_argument(&name, &[Arg::String], 0, &format!("Database.{method}"))?;
    required(ctx, &args, method, 2)?;
    let cmd = object!(ctx; method => name, field => argument(ctx, &args, 1));
    write(&db, cmd, argument(ctx, &args, 2))
}

fn get_principal<'js>(
    db: Object<'js>,
    Rest(args): Rest<Value<'js>>,
    method: &str,
    kind: &str,
    command: &str,
    field: &str,
) -> Result<Value<'js>> {
    let ctx = db.ctx();
    let name = argument(ctx, &args, 0);
    validate_argument(&name, &[Arg::String], 0, &format!("Database.{method}"))?;
    let selector = object!(ctx; kind => name.clone(), "db" => db.get::<_, Value>("_name")?);
    let cmd = assign(ctx, (object!(ctx; command => selector), argument(ctx, &args, 1)))?;
    let reply: Object = run_raw(&db, cmd, CommandTarget::Database)?;
    if let Some(entries) = reply.get::<_, Value>(field)?.as_array() {
        for entry in entries.iter::<Object>() {
            let entry = entry?;
            if strict_equal(&entry.get::<_, Value>(kind)?, &name) {
                return Ok(entry.into_value());
            }
        }
    }
    Ok(Value::new_null(ctx.clone()))
}

fn get_all<'js>(db: Object<'js>, Rest(args): Rest<Value<'js>>, command: &str) -> Result<Value<'js>> {
    let ctx = db.ctx();
    let cmd = assign(ctx, (object!(ctx; command => 1), argument(ctx, &args, 0)))?;
    run_raw(&db, cmd, CommandTarget::Database)
}

macro_rules! bind {
    ($ctx:expr, $proto:expr, $methods:expr; $($name:literal($length:literal) => $func:expr, $description:literal;)+) => {
        $(
            let method = Function::new($ctx.clone(), $func)?.with_name($name)?.with_length($length)?;
            $proto.prop($name, Property::from(method).writable().configurable())?;
            $methods.set($name, $description)?;
        )+
    };
}

pub fn register_users<'js>(ctx: &Ctx<'js>, proto: &Object<'js>, methods: &Object<'js>) -> Result<()> {
    bind! {ctx, proto, methods;
        "createUser"(2) => |This(db), args| create_principal(db, args, "createUser", "user", &["user", "roles"]), "Creates a user in this database.";
        "updateUser"(3) => |This(db), args| update_principal(db, args, "updateUser"), "Replaces fields of a user's definition, such as roles or password.";
        "changeUserPassword"(3) => change_password, "Changes a user's password.";
        "logout"(0) => logout, "Drops the credentials of the current connection.";
        "dropUser"(2) => |This(db), args| drop_principal(db, args, "dropUser"), "Removes a user from this database.";
        "dropAllUsers"(1) => |This(db), args| drop_all(db, args, "dropAllUsersFromDatabase"), "Removes every user defined in this database.";
        "auth"(0) => auth, "Authenticates the connection as the given user.";
        "grantRolesToUser"(3) => |This(db), args| permission_change(db, args, "grantRolesToUser", "roles"), "Adds roles to a user.";
        "revokeRolesFromUser"(3) => |This(db), args| permission_change(db, args, "revokeRolesFromUser", "roles"), "Removes roles from a user.";
        "getUser"(2) => |This(db), args| get_principal(db, args, "getUser", "user", "usersInfo", "users"), "Returns the definition of one user, or null.";
        "getUsers"(1) => |This(db), args| get_all(db, args, "usersInfo"), "Returns the definitions of all users in this database.";
    }
    Ok(())
}

pub fn register_roles<'js>(ctx: &Ctx<'js>, proto: &Object<'js>, methods: &Object<'js>) -> Result<()> {
    bind! {ctx, proto, methods;
        "createRole"(2) => |This(db), args| create_principal(db, args, "createRole", "role", &["role", "privileges", "roles"]), "Creates a role with the given privileges and inherited roles.";
        "updateRole"(3) => |This(db), args| update_principal(db, args, "updateRole"), "Replaces fields of a role's definition.";
        "dropRole"(2) => |This(db), args| drop_principal(db, args, "dropRole"), "Removes a user-defined role.";
        "dropAllRoles"(1) => |This(db), args| drop_all(db, args, "dropAllRolesFromDatabase"), "Removes every user-defined role in this database.";
        "grantRolesToRole"(3) => |This(db), args| permission_change(db, args, "grantRolesToRole", "roles"), "Makes a role inherit from additional roles.";
        "revokeRolesFromRole"(3) => |This(db), args| permission_change(db, args, "revokeRolesFromRole", "roles"), "Removes inherited roles from a role.";
        "grantPrivilegesToRole"(3) => |This(db), args| permission_change(db, args, "grantPrivilegesToRole", "privileges"), "Adds privileges to a role.";
        "revokePrivilegesFromRole"(3) => |This(db), args| permission_change(db, args, "revokePrivilegesFromRole", "privileges"), "Removes privileges from a role.";
        "getRole"(2) => |This(db), args| get_principal(db, args, "getRole", "role", "rolesInfo", "roles"), "Returns the definition of one role, or null.";
        "getRoles"(1) => |This(db), args| get_all(db, args, "rolesInfo"), "Returns the definitions of the roles in this database.";
    }
    Ok(())
}
