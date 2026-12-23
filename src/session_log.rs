//! The log file of a session, in the format of the server's structured logs.

use std::{
    path::PathBuf,
    sync::{Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use mongodb::bson::{doc, Bson, Document};
use rquickjs::{CatchResultExt, Coerced, Ctx, Object, Result, Value};

use crate::{
    js::{call, object},
    settings,
};

mod calls;
mod events;
mod file;
mod methods;

pub(crate) use calls::Logged;
pub(crate) use events::{Event, OidcEvent};
pub(crate) use file::timestamp;
use file::{remove_old_files, Entry, Retention, SessionLog};

/// A process has one session, and its exit handler must reach the file.
static LOG: Mutex<Option<SessionLog>> = Mutex::new(None);

fn log() -> MutexGuard<'static, Option<SessionLog>> {
    LOG.lock().unwrap_or_else(PoisonError::into_inner)
}

fn json(value: impl Into<Bson>) -> String {
    value.into().into_relaxed_extjson().to_string()
}

/// Follow the settings: open a log file, unless logging is disabled.
pub(crate) fn configure(ctx: &Ctx<'_>) -> Result<()> {
    let settings = settings::user(ctx);
    if settings.get("disableLogging")? {
        close();
        return Ok(());
    }
    if log().is_some() {
        return Ok(());
    }
    let custom: Option<String> = settings.get("logLocation")?;
    let prefix = if custom.is_some() { "mongosh_" } else { "" };
    let Some(directory) = custom.map(PathBuf::from).or_else(crate::state_file::shell_directory) else {
        return Ok(());
    };
    // The settings report a home directory that cannot be used.
    let Ok(created) = SessionLog::create(&directory, prefix, settings.get("logCompressionEnabled")?) else {
        return Ok(());
    };
    *log() = Some(created);
    remove_old_files(&directory, prefix, &retention(&settings)?);
    log_start();
    Ok(())
}

fn retention(settings: &Object<'_>) -> Result<Retention> {
    let positive = |name| -> Result<Option<f64>> {
        Ok(settings.get::<_, Value>(name)?.as_number().filter(|number| *number > 0.0))
    };
    let days = settings.get::<_, Value>("logRetentionDays")?.as_number().unwrap_or(30.0);
    Ok(Retention {
        age: Duration::try_from_secs_f64(days * 86_400.0).unwrap_or(Duration::MAX),
        files: positive("logMaxFileCount")?,
        bytes: positive("logRetentionGB")?.map(|size| size * 1024.0 * 1024.0 * 1024.0),
    })
}

fn log_start() {
    let variable = |name| std::env::var(name).ok();
    let attributes = doc! {
        "execPath": std::env::current_exe().ok().map(|path| path.to_string_lossy().into_owned()),
        "envInfo": { "EDITOR": variable("EDITOR"), "TERM": variable("TERM") },
        "version": env!("CARGO_PKG_VERSION"),
        "runtimeArch": std::env::consts::ARCH,
        "runtimePlatform": std::env::consts::OS,
    };
    event(Event::Start, Some(attributes));
}

/// Finish the file. Also called when the shell exits.
pub(crate) fn close() {
    if let Some(log) = log().take() {
        log.close();
    }
}

pub(crate) fn id() -> Option<String> {
    log().as_ref().map(|log| log.id.clone())
}

pub(crate) fn path() -> Option<String> {
    log().as_ref().map(|log| log.path.to_string_lossy().into_owned())
}

/// Write one entry, if there is a log.
fn write(entry: &Entry<'_>) {
    if let Some(log) = log().as_mut() {
        log.write(entry);
    }
}

fn is_open() -> bool {
    log().is_some()
}

pub(crate) fn event(event: Event, attributes: Option<Document>) {
    write_event(event, attributes.map(json));
}

/// Log an event with attributes in Extended JSON.
fn write_event(event: Event, attributes: Option<String>) {
    let (context, message) = event.context_and_message();
    write(&Entry { severity: "I", component: "MONGOSH", id: event.id(), context, message, attributes });
}

impl OidcEvent {
    /// The attributes must not have tokens or codes.
    pub(crate) fn log(self, attributes: Option<Document>) {
        let (severity, message) = self.severity_and_message();
        write(&Entry {
            severity,
            component: "OIDC-PLUGIN",
            id: self.id(),
            context: "mongosh-oidc",
            message,
            attributes: attributes.map(json),
        });
    }
}

/// Log a command that the user entered, unless it can hold a password.
pub(crate) fn input(source: &str) {
    let input = if crate::repl::is_sensitive(source) { "<sensitive command used>" } else { source };
    event(Event::Evaluate, Some(doc! { "input": input }));
}

/// Log what a statement or script threw.
pub(crate) fn error(ctx: &Ctx<'_>, thrown: &Value<'_>, interactive: bool) {
    if !is_open() {
        return;
    }
    let Ok(Some((message, attributes))) = describe_error(thrown).catch(ctx) else { return };
    write(&Entry {
        severity: "E",
        component: "MONGOSH",
        id: Event::Error.id(),
        context: if interactive { "repl" } else { Event::Error.context_and_message().0 },
        message: &message,
        attributes: Some(json(attributes)),
    });
}

fn describe_error(thrown: &Value<'_>) -> Result<Option<(String, Document)>> {
    let Some(error) = thrown.as_object().filter(|object| object.is_error()) else { return Ok(None) };
    let text = |name| Ok::<_, rquickjs::Error>(error.get::<_, Option<Coerced<String>>>(name)?.map(|text| text.0));
    let (name, message) = (text("name")?.unwrap_or_default(), text("message")?.unwrap_or_default());
    let mut attributes = doc! { "stack": text("stack")?, "name": &name, "message": &message };
    if let Some(code) = text("code")? {
        attributes.insert("code", code);
    }
    Ok(Some((format!("{name}: {message}"), attributes)))
}

/// Log a message of a script, with any value as its attributes.
pub(crate) fn custom<'js>(ctx: &Ctx<'js>, severity: &str, message: &str, value: &Value<'js>) -> Result<()> {
    if !is_open() {
        return Ok(());
    }
    // Reading the value can run code of the script, so the log is not locked here.
    let attributes = if crate::js::truthy(value)? { Some(attributes(ctx, value)?) } else { None };
    write(&Entry {
        severity,
        component: "MONGOSH-SCRIPTS",
        id: Event::Custom.id(),
        context: Event::Custom.context_and_message().0,
        message,
        attributes,
    });
    Ok(())
}

fn attributes<'js>(ctx: &Ctx<'js>, value: &Value<'js>) -> Result<String> {
    if let Some((_, attributes)) = describe_error(value)? {
        return Ok(json(attributes));
    }
    let options = object!(ctx; "relaxed" => true);
    let stringify = || call::<Option<String>>(&crate::ejson::api(ctx), "stringify", (value.clone(), options));
    if let Ok(Some(text)) = stringify().catch(ctx) {
        return Ok(text);
    }
    // Circular values, for example.
    Ok(json(doc! { "_inspected": crate::inspect::function(ctx).call::<_, String>((value.clone(),))? }))
}
