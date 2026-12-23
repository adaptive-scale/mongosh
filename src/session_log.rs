//! The log file of a session, in the format of the server's structured logs.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, PoisonError},
    time::{Duration, SystemTime},
};

use flate2::{write::GzEncoder, Compression};
use mongodb::bson::{doc, oid::ObjectId, Bson, DateTime, Document};
use rquickjs::{CatchResultExt, Coerced, Ctx, Result, Value};

use crate::{
    js::{call, object},
    settings,
};

mod api;

pub(crate) use api::Logged;

/// A process has one session, and its exit handler must reach the file.
static LOG: Mutex<Option<SessionLog>> = Mutex::new(None);

struct SessionLog {
    id: String,
    path: PathBuf,
    target: Target,
}

enum Target {
    Plain(File),
    Gzip(Box<GzEncoder<File>>),
}

/// The events that the shell itself logs, with the numbers mongosh gives them.
#[derive(Clone, Copy)]
pub(crate) enum Event {
    Start = 0,
    StartRepl = 2,
    Connect = 4,
    Error = 6,
    Evaluate = 7,
    ApiCall = 11,
    LoadFile = 12,
    LoadStartupFile = 14,
    Custom = 54,
}

impl Event {
    fn id(self) -> u32 {
        1_000_000_000 + self as u32
    }

    fn context_and_message(self) -> (&'static str, &'static str) {
        match self {
            Self::Start => ("log", "Starting log"),
            Self::StartRepl => ("repl", "Started REPL"),
            Self::Connect => ("connect", "Connecting to server"),
            Self::Evaluate => ("repl", "Evaluating input"),
            Self::ApiCall => ("shell-api", "Performed API call"),
            Self::LoadFile => ("shell-api", "Loading file via load()"),
            Self::LoadStartupFile => ("repl", "Loading .mongoshrc.js"),
            // The caller supplies the message.
            Self::Error => ("startup", ""),
            Self::Custom => ("custom-log", ""),
        }
    }
}

/// What happens while the user signs in, with the numbers of mongosh's OIDC plugin.
#[derive(Clone, Copy)]
pub(crate) enum OidcEvent {
    CallbackAccepted = 2,
    CallbackRejected = 3,
    Listening = 7,
    OpenBrowser = 9,
    NotifyDeviceFlow = 10,
    AttemptStarted = 11,
    AttemptFailed = 12,
    RefreshFailed = 14,
    Failed = 16,
    Succeeded = 17,
    Refreshed = 19,
}

impl OidcEvent {
    fn severity_and_message(self) -> (&'static str, &'static str) {
        match self {
            Self::CallbackAccepted => ("I", "OIDC callback accepted"),
            Self::CallbackRejected => ("W", "OIDC callback rejected"),
            Self::Listening => ("I", "Successfully listening on local server"),
            Self::OpenBrowser => ("I", "Opening browser"),
            Self::NotifyDeviceFlow => ("I", "Notifying user about device flow authentication"),
            Self::AttemptStarted => ("I", "Authentication attempt started"),
            Self::AttemptFailed => ("W", "Authentication attempt failed"),
            Self::RefreshFailed => ("W", "Token refresh failed"),
            Self::Failed => ("W", "Authentication failed"),
            Self::Succeeded => ("I", "Authentication succeeded"),
            Self::Refreshed => ("I", "Token refresh attempt succeeded"),
        }
    }

    /// The attributes must not have tokens or codes.
    pub(crate) fn log(self, attributes: Option<Document>) {
        if let Some(log) = log().as_mut() {
            let (severity, message) = self.severity_and_message();
            log.write(&Entry {
                severity,
                component: "OIDC-PLUGIN",
                id: 1_002_000_000 + self as u32,
                context: "mongosh-oidc",
                message,
                attributes: attributes.map(json),
            });
        }
    }
}

struct Entry<'a> {
    severity: &'a str,
    component: &'a str,
    id: u32,
    context: &'a str,
    message: &'a str,
    /// Extended JSON.
    attributes: Option<String>,
}

fn log() -> MutexGuard<'static, Option<SessionLog>> {
    LOG.lock().unwrap_or_else(PoisonError::into_inner)
}

fn json(value: impl Into<Bson>) -> String {
    value.into().into_relaxed_extjson().to_string()
}

/// The time as JavaScript writes it, always with three decimals.
pub(crate) fn timestamp(now: DateTime) -> String {
    let millis = now.timestamp_millis();
    let seconds = DateTime::from_millis(millis - millis.rem_euclid(1000)).try_to_rfc3339_string().unwrap_or_default();
    format!("{}.{:03}Z", seconds.trim_end_matches('Z'), millis.rem_euclid(1000))
}

impl Target {
    fn write_line(&mut self, line: &str) -> io::Result<()> {
        match self {
            Self::Plain(file) => file.write_all(line.as_bytes()),
            Self::Gzip(encoder) => encoder.write_all(line.as_bytes()).and_then(|()| encoder.flush()),
        }
    }
}

impl SessionLog {
    fn create(directory: &Path, prefix: &str, compress: bool) -> io::Result<Self> {
        let id = ObjectId::new().to_string();
        let path = directory.join(format!("{prefix}{id}_log{}", if compress { ".gz" } else { "" }));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(&path)?;
        let target = if compress {
            Target::Gzip(Box::new(GzEncoder::new(file, Compression::best())))
        } else {
            Target::Plain(file)
        };
        Ok(Self { id, path, target })
    }

    fn write(&mut self, entry: &Entry<'_>) {
        let mut line = format!(
            r#"{{"t":{{"$date":"{}"}},"s":{},"c":{},"id":{},"ctx":{},"msg":{}"#,
            timestamp(DateTime::now()),
            json(entry.severity),
            json(entry.component),
            entry.id,
            json(entry.context),
            json(entry.message),
        );
        if let Some(attributes) = &entry.attributes {
            line.push_str(r#","attr":"#);
            line.push_str(attributes);
        }
        line.push_str("}\n");
        // A full disk must not stop the session.
        let _ = self.target.write_line(&line);
    }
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
    let number = |name| -> Result<Option<f64>> { Ok(settings.get::<_, Value>(name)?.as_number()) };
    remove_old_files(
        &directory,
        prefix,
        &Retention {
            age: Duration::try_from_secs_f64(number("logRetentionDays")?.unwrap_or(30.0) * 86_400.0)
                .unwrap_or(Duration::MAX),
            files: number("logMaxFileCount")?.filter(|count| *count > 0.0),
            bytes: number("logRetentionGB")?.filter(|size| *size > 0.0).map(|size| size * 1024.0 * 1024.0 * 1024.0),
        },
    );
    let variable = |name| std::env::var(name).ok();
    event(
        Event::Start,
        Some(doc! {
            "execPath": std::env::current_exe().ok().map(|path| path.to_string_lossy().into_owned()),
            "envInfo": { "EDITOR": variable("EDITOR"), "TERM": variable("TERM") },
            "version": env!("CARGO_PKG_VERSION"),
            "runtimeArch": std::env::consts::ARCH,
            "runtimePlatform": std::env::consts::OS,
        }),
    );
    Ok(())
}

/// Finish the file. Also called when the shell exits.
pub(crate) fn close() {
    if let Some(SessionLog { target: Target::Gzip(encoder), .. }) = log().take() {
        let _ = encoder.finish();
    }
}

pub(crate) fn id() -> Option<String> {
    log().as_ref().map(|log| log.id.clone())
}

pub(crate) fn path() -> Option<String> {
    log().as_ref().map(|log| log.path.to_string_lossy().into_owned())
}

fn is_open() -> bool {
    log().is_some()
}

pub(crate) fn event(event: Event, attributes: Option<Document>) {
    write_event(event, attributes.map(json));
}

/// Log an event with attributes in Extended JSON.
fn write_event(event: Event, attributes: Option<String>) {
    if let Some(log) = log().as_mut() {
        let (context, message) = event.context_and_message();
        log.write(&Entry { severity: "I", component: "MONGOSH", id: event.id(), context, message, attributes });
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
    if let Some(log) = log().as_mut() {
        log.write(&Entry {
            severity: "E",
            component: "MONGOSH",
            id: Event::Error.id(),
            context: if interactive { "repl" } else { Event::Error.context_and_message().0 },
            message: &message,
            attributes: Some(json(attributes)),
        });
    }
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
    if let Some(log) = log().as_mut() {
        let context = Event::Custom.context_and_message().0;
        log.write(&Entry {
            severity,
            component: "MONGOSH-SCRIPTS",
            id: Event::Custom.id(),
            context,
            message,
            attributes,
        });
    }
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

struct Retention {
    age: Duration,
    files: Option<f64>,
    bytes: Option<f64>,
}

/// The time in the name of a log file.
fn created_at(name: &str, prefix: &str) -> Option<SystemTime> {
    let name = name.strip_prefix(prefix)?;
    let id = name.strip_suffix("_log.gz").or_else(|| name.strip_suffix("_log"))?;
    Some(ObjectId::parse_str(id).ok()?.timestamp().to_system_time())
}

/// Delete the oldest files until the rest is within the limits. A file of the
/// current session is the newest one, so it counts but stays.
fn remove_old_files(directory: &Path, prefix: &str, limits: &Retention) {
    let Ok(entries) = fs::read_dir(directory) else { return };
    let mut files: Vec<_> = entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter_map(|entry| Some((created_at(entry.file_name().to_str()?, prefix)?, entry.path())))
        .collect();
    files.sort_by(|left, right| right.cmp(left));
    let now = SystemTime::now();
    let (mut count, mut bytes) = (0.0, 0.0);
    for (index, (created, path)) in files.into_iter().enumerate() {
        count += 1.0;
        bytes += fs::metadata(&path).map_or(0.0, |metadata| metadata.len() as f64);
        let expired = now.duration_since(created).is_ok_and(|age| age > limits.age);
        let excess = limits.files.is_some_and(|limit| count > limit) || limits.bytes.is_some_and(|limit| bytes > limit);
        if index > 0 && (expired || excess) {
            let _ = fs::remove_file(path);
        }
    }
}

/// Values for the `log` global.
pub(crate) fn debug_severity(level: Option<&Value<'_>>) -> String {
    let level = level.and_then(Value::as_number).filter(|level| (1.0..=5.0).contains(level)).unwrap_or(1.0);
    format!("D{level}")
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeSet, fs, time::Duration};

    use mongodb::bson::DateTime;

    use super::{created_at, remove_old_files, timestamp, Retention};

    #[test]
    fn old_files_are_removed_and_others_stay() {
        let directory = std::env::temp_dir().join(format!("mongo-sh-log-{}", std::process::id()));
        fs::create_dir_all(&directory).unwrap();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        let name = |age: u64| format!("{:08x}{}_log", now - age, "0".repeat(16));
        let remaining = |limits: Retention| {
            for age in [0, 100, 200, 1000] {
                fs::write(directory.join(name(age)), [0; 10]).unwrap();
            }
            for other in ["config.json", "mongosh_0123456789abcdef01234567_log", "x_log"] {
                fs::write(directory.join(other), "").unwrap();
            }
            remove_old_files(&directory, "", &limits);
            let left: BTreeSet<_> = fs::read_dir(&directory)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect();
            assert!(["config.json", "mongosh_0123456789abcdef01234567_log", "x_log"].iter().all(|n| left.contains(*n)));
            [0, 100, 200, 1000].into_iter().filter(|age| left.contains(&name(*age))).collect::<Vec<_>>()
        };
        let age = Duration::from_secs(500);
        assert_eq!(remaining(Retention { age, files: None, bytes: None }), [0, 100, 200]);
        assert_eq!(remaining(Retention { age, files: Some(2.0), bytes: None }), [0, 100]);
        assert_eq!(remaining(Retention { age, files: None, bytes: Some(15.0) }), [0]);
        assert_eq!(remaining(Retention { age: Duration::ZERO, files: None, bytes: Some(1.0) }), [0]);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn timestamps_keep_their_trailing_zeros() {
        assert_eq!(timestamp(DateTime::from_millis(1_700)), "1970-01-01T00:00:01.700Z");
        assert_eq!(timestamp(DateTime::from_millis(0)), "1970-01-01T00:00:00.000Z");
    }

    #[test]
    fn only_log_files_have_a_creation_time() {
        assert!(created_at("6b2be8c60bd2284d99076b5e_log", "").is_some());
        assert!(created_at("mongosh_6b2be8c60bd2284d99076b5e_log.gz", "mongosh_").is_some());
        for name in ["6b2be8c60bd2284d99076b5e", "config_log", "mongosh_6b2be8c60bd2284d99076b5e_log"] {
            assert!(created_at(name, "").is_none(), "{name}");
        }
    }
}
