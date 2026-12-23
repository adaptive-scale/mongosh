//! Database-level user, role, and authentication helpers.

use md5::{Digest, Md5};
use rquickjs::{
    function::{Rest, This},
    Coerced, Ctx, Exception, Object, Result, Value,
};

use super::{assign, run_raw, truthy, without, write, Database, Target};
use crate::{
    class_builder::ClassBuilder,
    errors::{self, required, validate_argument, ArgumentType as Arg},
    js::{object, strict_equal, typeof_name, Param},
};

fn create_principal<'js>(
    db: Database<'js>,
    Param(principal): Param<'js>,
    Param(write_concern): Param<'js>,
    method: &str,
    kind: &str,
    fields: &[&str],
) -> Result<Value<'js>> {
    let ctx = db.ctx();
    validate_argument(&principal, &[Arg::Object], 0, &format!("Database.{method}"))?;
    let principal: Object = principal
        .into_object()
        .ok_or_else(|| Exception::throw_type(ctx, "Cannot convert undefined or null to object"))?;
    for key in fields {
        if principal.get::<_, Value>(*key)?.is_undefined() {
            return Err(errors::invalid(ctx, format!("Missing required property: \"{key}\"")));
        }
    }
    if kind == "user" {
        if db.name() == "$external" {
            if principal.contains_key("pwd")? {
                return Err(errors::invalid(ctx, "Cannot set password for users on the $external database"));
            }
        } else if principal.get::<_, Value>("pwd")?.is_undefined() {
            return Err(errors::invalid(ctx, "Missing required property: \"pwd\""));
        }
    }
    if principal.get::<_, Coerced<bool>>(method)?.0 {
        return Err(errors::invalid(ctx, format!("Cannot set {method} field in helper method")));
    }
    let command =
        assign(ctx, (object!(ctx; method => principal.get::<_, Value>(kind)?), without(&principal, &[kind])?))?;
    if kind == "user" {
        apply_password_digestor(&command, principal.get(kind)?)?;
    }
    write(&db, command, write_concern)
}

fn update_principal<'js>(
    db: Database<'js>,
    Param(name): Param<'js>,
    Param(changes): Param<'js>,
    Param(write_concern): Param<'js>,
    method: &str,
) -> Result<Value<'js>> {
    let ctx = db.ctx();
    validate_argument(&name, &[Arg::String], 0, &format!("Database.{method}"))?;
    required(&format!("Database.{method}"), &[&name, &changes])?;
    let command = assign(ctx, (object!(ctx; method => name.clone()), changes))?;
    if method == "updateUser" {
        apply_password_digestor(&command, name)?;
    }
    write(&db, command, write_concern)
}

fn apply_password_digestor<'js>(command: &Object<'js>, user: Value<'js>) -> Result<()> {
    let ctx = command.ctx();
    let digestor: Value = command.get("passwordDigestor")?;
    command.remove("passwordDigestor")?;
    if digestor.is_undefined() {
        return Ok(());
    }
    let name = digestor.as_string().map(rquickjs::String::to_string).transpose()?;
    match name.as_deref() {
        Some("server") => command.set("digestPassword", true),
        Some("client") => {
            let password: Value = command.get("pwd")?;
            let Some(password) = password.as_string() else {
                let kind = typeof_name(&password);
                return Err(errors::invalid(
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
        _ => Err(errors::invalid(
            ctx,
            format!(
                "Invalid field: passwordDigestor must be 'client' or 'server', got {}",
                digestor.get::<Coerced<String>>()?.0
            ),
        )),
    }
}

fn change_password<'js>(
    This(db): This<Database<'js>>,
    Param(name): Param<'js>,
    Param(password): Param<'js>,
    Param(write_concern): Param<'js>,
) -> Result<Value<'js>> {
    let ctx = db.ctx();
    required("Database.changeUserPassword", &[&name, &password])?;
    write(&db, object!(ctx; "updateUser" => name, "pwd" => password), write_concern)
}

fn logout(This(db): This<Database<'_>>) -> Result<Object<'_>> {
    let ctx = db.ctx();
    let status: Object = run_raw(&db, object!(ctx; "connectionStatus" => 1), Target::Database)?;
    let auth_info: Object = status.get("authInfo")?;
    let users: rquickjs::Array = auth_info.get("authenticatedUsers")?;
    let name = db.name();
    for user in users.iter::<Object>() {
        if user?.get::<_, String>("db")? == name {
            // Replace the pool so no subsequent operation can use an authenticated socket.
            let clear = Value::new_null(ctx.clone());
            let credentials = object!(ctx; "username" => clear.clone(), "password" => clear.clone(),
                "authSource" => clear.clone(), "authMechanism" => clear);
            crate::mongo::reconnect(&db.mongo(), &credentials)?;
            return Ok(object!(ctx; "ok" => 1));
        }
    }
    run_raw(&db, object!(ctx; "logout" => 1), Target::Database)
}

fn prompt(ctx: &Ctx<'_>) -> Result<String> {
    crate::process::password_prompt(ctx, None)
}

fn auth<'js>(This(db): This<Database<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let ctx = db.ctx();
    let credentials = match args.as_slice() {
        [user] if user.is_string() => object!(ctx; "user" => user.clone(), "pwd" => prompt(ctx)?),
        [doc] => assign(ctx, (Object::new(ctx.clone())?, doc.clone()))?,
        [user, password] => object!(ctx; "user" => user.clone(), "pwd" => password.clone()),
        _ => {
            return Err(errors::invalid(
                ctx,
                "auth expects (username), (username, password), or ({ user: username, pwd: password })",
            ))
        }
    };
    let user: Value = credentials.get("user")?;
    let password: Value = credentials.get("pwd")?;
    let mechanism: Value = credentials.get("mechanism")?;
    if !(truthy(&mechanism)? || truthy(&user)? && truthy(&password)?) {
        return Err(errors::invalid(
            ctx,
            "auth expects user document with at least 'user' and 'pwd' or 'mechanism' fields",
        ));
    }
    if credentials.contains_key("digestPassword")? {
        return Err(errors::unimplemented(ctx, "digestPassword is not supported for authentication."));
    }
    let user = if user.is_undefined() { Value::new_null(ctx.clone()) } else { user };
    let password = if password.is_undefined() { Value::new_null(ctx.clone()) } else { password };
    let rewritten = object!(ctx; "username" => user, "password" => password,
        "authSource" => db.name(), "authMechanism" => mechanism);
    crate::mongo::reconnect(&db.mongo(), &rewritten)?;
    Ok(object!(ctx; "ok" => 1))
}

fn drop_principal<'js>(
    db: Database<'js>,
    Param(name): Param<'js>,
    Param(write_concern): Param<'js>,
    method: &str,
) -> Result<Value<'js>> {
    let ctx = db.ctx();
    validate_argument(&name, &[Arg::String], 0, &format!("Database.{method}"))?;
    let cmd = object!(ctx; method => name);
    write(&db, cmd, write_concern)
}

fn drop_all<'js>(db: Database<'js>, Param(concern): Param<'js>, method: &str) -> Result<Value<'js>> {
    let ctx = db.ctx();
    let cmd = object!(ctx; method => 1);
    if truthy(&concern)? {
        cmd.set("writeConcern", concern)?;
    }
    run_raw(&db, cmd, Target::Database)
}

fn permission_change<'js>(
    db: Database<'js>,
    Param(name): Param<'js>,
    Param(granted): Param<'js>,
    Param(write_concern): Param<'js>,
    method: &str,
    field: &str,
) -> Result<Value<'js>> {
    let ctx = db.ctx();
    validate_argument(&name, &[Arg::String], 0, &format!("Database.{method}"))?;
    required(&format!("Database.{method}"), &[&name, &granted])?;
    write(&db, object!(ctx; method => name, field => granted), write_concern)
}

fn get_principal<'js>(
    db: Database<'js>,
    Param(name): Param<'js>,
    Param(options): Param<'js>,
    method: &str,
    kind: &str,
    command: &str,
    field: &str,
) -> Result<Value<'js>> {
    let ctx = db.ctx();
    validate_argument(&name, &[Arg::String], 0, &format!("Database.{method}"))?;
    let selector = object!(ctx; kind => name.clone(), "db" => db.name());
    let cmd = assign(ctx, (object!(ctx; command => selector), options))?;
    let reply: Object = run_raw(&db, cmd, Target::Database)?;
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

fn get_all<'js>(db: Database<'js>, Param(options): Param<'js>, command: &str) -> Result<Value<'js>> {
    let ctx = db.ctx();
    let cmd = assign(ctx, (object!(ctx; command => 1), options))?;
    run_raw(&db, cmd, Target::Database)
}

pub(super) fn register_users<'js>(class: &mut ClassBuilder<'js>) -> Result<()> {
    crate::js::methods! { in class;
        "createUser"(2) => |This(db), principal, write_concern| create_principal(db, principal, write_concern, "createUser", "user", &["user", "roles"]), "Creates a user in this database.";
        "updateUser"(3) => |This(db), name, changes, write_concern| update_principal(db, name, changes, write_concern, "updateUser"), "Replaces fields of a user's definition, such as roles or password.";
        "changeUserPassword"(3) => change_password, "Changes a user's password.";
        "logout"(0) => logout, "Drops the credentials of the current connection.";
        "dropUser"(2) => |This(db), name, write_concern| drop_principal(db, name, write_concern, "dropUser"), "Removes a user from this database.";
        "dropAllUsers"(1) => |This(db), concern| drop_all(db, concern, "dropAllUsersFromDatabase"), "Removes every user defined in this database.";
        "auth"(0) => auth, "Authenticates the connection as the given user.";
        "grantRolesToUser"(3) => |This(db), name, granted, write_concern| permission_change(db, name, granted, write_concern, "grantRolesToUser", "roles"), "Adds roles to a user.";
        "revokeRolesFromUser"(3) => |This(db), name, granted, write_concern| permission_change(db, name, granted, write_concern, "revokeRolesFromUser", "roles"), "Removes roles from a user.";
        "getUser"(2) => |This(db), name, options| get_principal(db, name, options, "getUser", "user", "usersInfo", "users"), "Returns the definition of one user, or null.";
        "getUsers"(1) => |This(db), options| get_all(db, options, "usersInfo"), "Returns the definitions of all users in this database.";
    }
    Ok(())
}

pub(super) fn register_roles<'js>(class: &mut ClassBuilder<'js>) -> Result<()> {
    crate::js::methods! { in class;
        "createRole"(2) => |This(db), principal, write_concern| create_principal(db, principal, write_concern, "createRole", "role", &["role", "privileges", "roles"]), "Creates a role with the given privileges and inherited roles.";
        "updateRole"(3) => |This(db), name, changes, write_concern| update_principal(db, name, changes, write_concern, "updateRole"), "Replaces fields of a role's definition.";
        "dropRole"(2) => |This(db), name, write_concern| drop_principal(db, name, write_concern, "dropRole"), "Removes a user-defined role.";
        "dropAllRoles"(1) => |This(db), concern| drop_all(db, concern, "dropAllRolesFromDatabase"), "Removes every user-defined role in this database.";
        "grantRolesToRole"(3) => |This(db), name, granted, write_concern| permission_change(db, name, granted, write_concern, "grantRolesToRole", "roles"), "Makes a role inherit from additional roles.";
        "revokeRolesFromRole"(3) => |This(db), name, granted, write_concern| permission_change(db, name, granted, write_concern, "revokeRolesFromRole", "roles"), "Removes inherited roles from a role.";
        "grantPrivilegesToRole"(3) => |This(db), name, granted, write_concern| permission_change(db, name, granted, write_concern, "grantPrivilegesToRole", "privileges"), "Adds privileges to a role.";
        "revokePrivilegesFromRole"(3) => |This(db), name, granted, write_concern| permission_change(db, name, granted, write_concern, "revokePrivilegesFromRole", "privileges"), "Removes privileges from a role.";
        "getRole"(2) => |This(db), name, options| get_principal(db, name, options, "getRole", "role", "rolesInfo", "roles"), "Returns the definition of one role, or null.";
        "getRoles"(1) => |This(db), options| get_all(db, options, "rolesInfo"), "Returns the definitions of the roles in this database.";
    }
    Ok(())
}
