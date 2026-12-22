//! Database-level replication and sharding reports.

use crate::errors;
use crate::errors::{ErrorClass, ErrorCode};
use rquickjs::{
    function::{Rest, This},
    Array, Coerced, Constructor, Ctx, Error, Function, Object, Result, Value,
};

use super::{argument, assign, call, command_result, mongo, truthy};
use super::{run_raw, CommandTarget};
use crate::js::object;
use crate::{engine::msh, sharding};

fn endpoint<'js>(oplog: &Object<'js>, direction: i32) -> Result<Option<Object<'js>>> {
    let cursor: Object = call(oplog, "find", ())?;
    let cursor: Object = call(&cursor, "sort", (object!(oplog.ctx(); "$natural" => direction),))?;
    let cursor: Object = call(&cursor, "limit", (1,))?;
    call(&cursor, "tryNext", ())
}

fn seconds(entry: &Object<'_>) -> Result<f64> {
    let timestamp: Value = entry.get("ts")?;
    if let Some(timestamp) = timestamp.as_object() {
        if timestamp.get::<_, Value>("getHighBits")?.is_function() {
            let seconds: Coerced<i32> = call(timestamp, "getHighBits", ())?;
            return Ok(f64::from(seconds.0 as u32));
        }
    }
    Ok(f64::NAN)
}

fn round(value: f64) -> f64 {
    (value + 0.5).floor()
}

fn date_string(ctx: &Ctx<'_>, seconds: f64) -> Result<String> {
    let ctor: Constructor = ctx.globals().get("Date")?;
    let date: Object = ctor.construct((seconds * 1000.0,))?;
    call(&date, "toString", ())
}

fn get_replication_info(This(db): This<Object<'_>>) -> Result<Object<'_>> {
    let ctx = db.ctx();
    let local: Object = call(&db, "getSiblingDB", ("local",))?;
    let names: Array = call(&local, "getCollectionNames", ())?;
    if !call::<bool>(names.as_object(), "includes", ("oplog.rs",))? {
        return Err(errors::coded(
            ctx,
            ErrorClass::MongoshInvalidInputError,
            ErrorCode::NoReplicaSet,
            "Replication not detected. Are you connected to a replset?",
        ));
    }
    let oplog: Object = call(&local, "getCollection", ("oplog.rs",))?;
    let stats: Value = call(&oplog, "stats", ())?;
    let max = stats.as_object().map(|stats| stats.get::<_, Value>("maxSize")).transpose()?;
    let max_size = match max {
        Some(max) if truthy(&max)? => max.get::<Coerced<f64>>()?.0,
        _ => {
            let json: Object = ctx.globals().get("JSON")?;
            let stats: Coerced<String> = call(&json, "stringify", (stats,))?;
            return Err(errors::coded(
                ctx,
                ErrorClass::MongoshRuntimeError,
                ErrorCode::NotConnected,
                format!("Could not get stats for local.oplog.rs collection. collstats returned {}", stats.0),
            ));
        }
    };
    let size: Coerced<f64> = stats.as_object().expect("stats is an object").get("size")?;
    const MB: f64 = 1024.0 * 1024.0;
    let config_mb = max_size / MB;
    let log_mb = if size.0.is_nan() { f64::NAN } else { max_size.max(size.0) / MB };
    let result = object!(ctx; "configuredLogSizeMB" => config_mb, "logSizeMB" => log_mb, "usedMB" => (size.0 / MB * 100.0).ceil() / 100.0);
    let (Some(first), Some(last)) = (endpoint(&oplog, 1)?, endpoint(&oplog, -1)?) else {
        return Err(errors::coded(
            ctx,
            ErrorClass::MongoshRuntimeError,
            ErrorCode::NotConnected,
            "objects not found in local.oplog.$main -- is this a new and empty db instance?",
        ));
    };
    let first = seconds(&first)?;
    let last = seconds(&last)?;
    if !first.is_nan() && !last.is_nan() {
        let diff = last - first;
        result.set("timeDiff", diff)?;
        result.set("timeDiffHours", round(diff / 36.0) / 100.0)?;
        result.set("tFirst", date_string(ctx, first)?)?;
        result.set("tLast", date_string(ctx, last)?)?;
        let now: Object = ctx.globals().get::<_, Constructor>("Date")?.construct(())?;
        result.set("now", call::<String>(&now, "toString", ())?)?;
    } else {
        result.set("errmsg", "ts element not found in oplog objects")?;
    }
    Ok(result)
}

fn print_replication(This(db): This<Object<'_>>) -> Result<Value<'_>> {
    let ctx = db.ctx();
    let info: Object = match call(&db, "getReplicationInfo", ()) {
        Ok(info) => info,
        Err(Error::Exception) => {
            let error = ctx.catch();
            let hello: Object = run_raw(&db, object!(ctx; "isMaster" => 1), CommandTarget::Database)?;
            if hello.get::<_, Coerced<bool>>("arbiterOnly")?.0 {
                return command_result(
                    ctx,
                    "StatsResult",
                    object!(ctx; "message" => "cannot provide replication status from an arbiter"),
                );
            }
            if !hello.get::<_, Coerced<bool>>("ismaster")?.0 {
                let report: Object = call(&db, "printSecondaryReplicationInfo", ())?;
                let message = object!(ctx; "message" => "this is a secondary, printing secondary replication info.");
                let value = assign(ctx, (message, report.get::<_, Value>("value")?))?;
                return command_result(ctx, "StatsResult", value);
            }
            return Err(ctx.throw(error));
        }
        Err(error) => return Err(error),
    };
    let text = |name| -> Result<String> { Ok(info.get::<_, Coerced<String>>(name)?.0) };
    let value = object!(ctx;
        "actual oplog size" => format!("{} MB", text("logSizeMB")?),
        "configured oplog size" => format!("{} MB", text("configuredLogSizeMB")?),
        "log length start to end" => format!("{} secs ({} hrs)", text("timeDiff")?, text("timeDiffHours")?),
        "oplog first event time" => info.get::<_, Value>("tFirst")?,
        "oplog last event time" => info.get::<_, Value>("tLast")?,
        "now" => info.get::<_, Value>("now")?,
    );
    command_result(ctx, "StatsResult", value)
}

fn print_secondary_replication(This(db): This<Object<'_>>) -> Result<Value<'_>> {
    let ctx = db.ctx();
    let local: Object = call(&db, "getSiblingDB", ("local",))?;
    let config: Object = call(&local, "getCollection", ("system.replset",))?;
    if !call::<Coerced<bool>>(&config, "findOne", ())?.0 {
        return Err(errors::coded(
            ctx,
            ErrorClass::MongoshInvalidInputError,
            ErrorCode::NoReplicaSet,
            "local.system.replset is empty. Are you connected to a replica set?",
        ));
    }
    let status: Object = run_raw(&db, object!(ctx; "replSetGetStatus" => 1), CommandTarget::Admin)?;
    let members: Array = status.get("members")?;
    let mut reference = Value::new_null(ctx.clone());
    for member in members.iter::<Object>() {
        let member = member?;
        if member.get::<_, Value>("state")?.as_number() == Some(1.0) {
            reference = member.get("optimeDate")?;
            break;
        }
    }
    let report = Object::new(ctx.clone())?;
    for member in members.iter::<Option<Object>>() {
        let Some(member) = member? else {
            return Err(errors::coded(
                ctx,
                ErrorClass::MongoshRuntimeError,
                ErrorCode::NotConnected,
                "Member returned from command replSetGetStatus is null",
            ));
        };
        if matches!(member.get::<_, Value>("state")?.as_number(), Some(1.0 | 7.0)) {
            continue;
        }
        let row = Object::new(ctx.clone())?;
        if member.get::<_, Coerced<bool>>("optime")?.0 && member.get::<_, Value>("health")?.as_number() != Some(0.0) {
            if reference.is_null() || reference.is_undefined() {
                return Err(errors::coded(
                    ctx,
                    ErrorClass::MongoshRuntimeError,
                    ErrorCode::NotConnected,
                    "getReplLag startOptimeDate is null",
                ));
            }
            let optime: Object = member.get("optimeDate")?;
            let has_primary = truthy(&reference)?;
            if has_primary {
                row.set("syncedTo", call::<String>(&optime, "toString", ())?)?;
            }
            let reference = reference.get::<Coerced<f64>>()?.0;
            let actual = optime.as_value().get::<Coerced<f64>>()?.0;
            let lag = (reference - actual) / 1000.0;
            let hours = round(lag / 36.0) / 100.0;
            let suffix = if has_primary { "primary " } else { "freshest member (no primary available at the moment)" };
            row.set("replLag", format!("{} secs ({hours} hrs) behind the {suffix}", round(lag)))?;
        } else {
            row.set("no replication info, yet.  State", member.get::<_, Value>("stateStr")?)?;
        }
        let name: Coerced<String> = member.get("name")?;
        report.set(format!("source: {}", name.0), row)?;
    }
    command_result(ctx, "StatsResult", report)
}

fn print_sharding<'js>(This(db): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = db.ctx();
    sharding::warn_if_not_mongos(mongo(&db)?)?;
    let config: Object = call(&db, "getSiblingDB", ("config",))?;
    let output: Function = msh(ctx).get("getPrintableShardStatus")?;
    let report: Value = output.call((config, argument(ctx, &args, 0)))?;
    command_result(ctx, "StatsResult", report)
}

pub fn register<'js>(proto: &Object<'js>, methods: &Object<'js>) -> Result<()> {
    crate::js::methods! { &proto, methods;
        "printShardingStatus"(1) => print_sharding, "Prints the sharding configuration and chunk distribution.";
        "printSecondaryReplicationInfo"(0) => print_secondary_replication, "Prints how far each secondary lags behind the primary.";
        "getReplicationInfo"(0) => get_replication_info, "Returns the size and time range of the oplog.";
        "printReplicationInfo"(0) => print_replication, "Prints the size and time range of the oplog.";
        "printSlaveReplicationInfo"(0) => |This(db): This<Object<'js>>| -> Result<()> {
            Err(errors::coded(db.ctx(), ErrorClass::MongoshDeprecatedError, ErrorCode::Deprecated, "Method deprecated, use db.printSecondaryReplicationInfo instead"))
        }, "Removed. Use printSecondaryReplicationInfo().";
        "setSecondaryOk"(0) => |This(db): This<Object<'js>>| call::<()>(&mongo(&db)?, "setSecondaryOk", ()), "Deprecated. Allows reads from secondaries on this connection.";
    }
    Ok(())
}
