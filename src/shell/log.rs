//! The `log` global, which writes to the log file of the session.

use rquickjs::{function::Opt, Ctx, Exception, Object, Result, Value};

use crate::{class_builder::ClassBuilder, classes::ShellClass, session_log};

fn write<'js>(ctx: &Ctx<'js>, severity: &str, message: &Opt<Value<'js>>, value: Opt<Value<'js>>) -> Result<()> {
    let Some(message) = message.0.as_ref().and_then(Value::as_string) else {
        return Err(Exception::throw_type(ctx, "Cannot log messages without a message field"));
    };
    let value = value.0.unwrap_or_else(|| Value::new_undefined(ctx.clone()));
    session_log::custom(ctx, severity, &message.to_string()?, &value)
}

fn debug_severity(level: Option<&Value<'_>>) -> String {
    let level = level.and_then(Value::as_number).filter(|level| (1.0..=5.0).contains(level)).unwrap_or(1.0);
    format!("D{level}")
}

pub(super) fn register<'js>(ctx: &Ctx<'js>) -> Result<Object<'js>> {
    let mut class =
        ClassBuilder::new(ctx, ShellClass::ShellLog, "Shell log methods")?.prefix("log").docs(crate::help::REPOSITORY);
    crate::js::methods! { in class;
        "getPath"(0) => session_log::path, "Gets a path to the current log file";
        "info"(2) => |ctx: Ctx<'js>, message, value| write(&ctx, "I", &message, value), "Writes a custom info message to the log file";
        "warn"(2) => |ctx: Ctx<'js>, message, value| write(&ctx, "W", &message, value), "Writes a custom warning message to the log file";
        "error"(2) => |ctx: Ctx<'js>, message, value| write(&ctx, "E", &message, value), "Writes a custom error message to the log file";
        "fatal"(2) => |ctx: Ctx<'js>, message, value| write(&ctx, "F", &message, value), "Writes a custom fatal message to the log file";
        "debug"(3) => |ctx: Ctx<'js>, message, value, Opt(level): Opt<Value<'js>>| {
            write(&ctx, &debug_severity(level.as_ref()), &message, value)
        }, "Writes a custom debug message to the log file";
    }
    class.finish(0, |ctx: Ctx<'js>| Object::new(ctx))?;
    ShellClass::ShellLog.construct(ctx, ())
}
