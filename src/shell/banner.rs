//! What the shell prints when it starts.

use rquickjs::{Coerced, Ctx, Object, Result, Value};

use super::output;
use crate::{
    active::Active,
    handles::{Database, Mongo},
    js::{if_ok, object, state},
    native::Topology,
    settings,
};

fn is_enterprise(build_info: &Object<'_>) -> Result<bool> {
    let modules: Value = build_info.get("modules")?;
    let Some(modules) = modules.as_array() else { return Ok(false) };
    Ok(modules
        .iter::<Value>()
        .flatten()
        .any(|module| module.as_string().is_some_and(|name| name.to_string().is_ok_and(|name| name == "enterprise"))))
}

fn server_line<'js>(ctx: &Ctx<'js>, mongo: &Mongo<'js>) -> Result<String> {
    let command = object!(ctx; "buildInfo" => 1);
    let info: Object = crate::command::run_named(mongo, "admin", command, Default::default())?;
    state::<Active>(ctx).enterprise.set(is_enterprise(&info)?);
    let version = info.get::<_, Coerced<String>>("version")?.0;
    Ok(match Topology::from_hello(&crate::command::hello(mongo)?)? {
        Topology::Router => format!("{version}  (mongos)"),
        Topology::Replica { name, role } => format!("{version}  (replica set {name}, {role})"),
        Topology::Standalone => format!("{version}  (standalone)"),
    })
}

fn startup_warnings<'js>(ctx: &Ctx<'js>, mongo: &Mongo<'js>) -> Result<String> {
    let topic = rquickjs::String::from_str(ctx.clone(), "startupWarnings")?.into_value();
    let warnings: Object =
        crate::mongo::show::for_mongo(ctx, mongo, topic, Value::new_undefined(ctx.clone()))?.get()?;
    output::show_banner(warnings.get("value")?)
}

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Colors for the parts of the banner, when the terminal shows them.
struct Style {
    colors: bool,
}

impl Style {
    fn paint(&self, on: &str, text: &str, off: &str) -> String {
        if self.colors {
            format!("\x1b[{on}m{text}\x1b[{off}m")
        } else {
            text.to_owned()
        }
    }

    fn green(&self, text: &str) -> String {
        self.paint("38;5;35", text, "39")
    }

    fn dim(&self, text: &str) -> String {
        self.paint("2", text, "22")
    }

    /// The name of the shell in a box.
    fn title(&self) -> String {
        const TAGLINE: &str = "MongoDB shell, written in Rust";
        let title = format!("mongo-sh {VERSION}");
        let rule = "─".repeat(title.len() + TAGLINE.len() + 9);
        let side = self.green("│");
        [
            self.green(&format!("╭{rule}╮")),
            format!("{side}  {}  {}  {TAGLINE}  {side}", output::bold(&self.green(&title), self.colors), self.dim("·")),
            self.green(&format!("╰{rule}╯")),
        ]
        .join("\n")
    }

    /// Aligned labels and values.
    fn table(&self, rows: &[(&str, String)]) -> String {
        let width = rows.iter().map(|(label, _)| label.len() + 1).max().unwrap_or(0);
        let line = |(label, value): &(&str, String)| {
            format!("  {}  {value}", self.dim(&format!("{:<width$}", format!("{label}:"))))
        };
        rows.iter().map(line).collect::<Vec<_>>().join("\n")
    }

    fn hint(&self) -> String {
        let [first, help, databases, quit] =
            ["Type", "for commands,", "to list databases,", "to quit."].map(|text| self.dim(text));
        format!("  {first} help {help} show dbs {databases} exit {quit}")
    }
}

/// The address, versions and other facts of the session.
fn facts<'js>(ctx: &Ctx<'js>, database: Option<&Database<'js>>) -> Vec<(&'static str, String)> {
    let mut facts = Vec::new();
    if let Some(mongo) = database.map(Database::mongo) {
        facts.push(("Connecting to", mongo.redacted_uri()));
        facts.extend(if_ok(ctx, server_line(ctx, &mongo)).map(|server| ("Using MongoDB", server)));
    }
    facts.push(("Using mongo-sh", VERSION.to_owned()));
    facts.push(("Database", database.map_or_else(|| "not connected (--nodb)".to_owned(), Database::name)));
    facts.extend(crate::session_log::id().map(|id| ("Current log ID", id)));
    facts
}

pub(crate) fn banner(ctx: &Ctx<'_>) -> String {
    let startup = settings::startup(ctx);
    let style = Style { colors: startup.colors };
    let greets = !settings::enabled(ctx, "disableGreetingMessage");
    let database = crate::active::database(ctx);

    let title = if greets { style.title() } else { String::new() };
    let facts = style.table(&facts(ctx, database.as_ref()));
    let mut text = if greets { format!("{title}\n\n{facts}\n\n{}\n", style.hint()) } else { format!("\n{facts}\n") };
    if !startup.skip_startup_warnings {
        let warnings = database.and_then(|db| if_ok(ctx, startup_warnings(ctx, &db.mongo())));
        if let Some(warnings) = warnings.filter(|warnings| !warnings.is_empty()) {
            text += &format!("\n{}\n", warnings.strip_suffix('\n').unwrap_or(&warnings));
        }
    }
    if let Some(notice) = crate::updates::notice(ctx) {
        text += &format!("\n  {notice}\n");
    }
    text
}
