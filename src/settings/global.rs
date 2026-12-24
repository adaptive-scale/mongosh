//! The configuration file that an administrator writes for all users.

use std::{io, path::PathBuf};

use rquickjs::{CatchResultExt, Ctx, IntoJs, Object, Result, Value};
use yaml_rust2::{Yaml, YamlLoader};

use super::definitions::{setting, InputSource};

/// Settings about telemetry, which mongo-sh does not have.
const MONGOSH_ONLY: &[&str] = &["forceDisableTelemetry", "telemetryEndpoint"];

/// Where mongosh looks, so that one file serves both shells.
fn paths() -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> =
        std::env::var_os("MONGOSH_GLOBAL_CONFIG_FILE_FOR_TESTING").map(PathBuf::from).into_iter().collect();
    if cfg!(windows) {
        let beside_program = std::env::current_exe().ok().map(|program| program.with_file_name("mongosh.cfg"));
        paths.extend(beside_program);
        return paths;
    }
    if cfg!(target_os = "macos") {
        paths.extend(["/usr/local/etc/mongosh.conf", "/opt/homebrew/etc/mongosh.conf"].map(PathBuf::from));
    }
    paths.push("/etc/mongosh.conf".into());
    paths
}

/// Copy the valid settings of the first file that exists.
pub(super) fn load<'js>(ctx: &Ctx<'js>, target: &Object<'js>) -> Result<()> {
    let found = paths().into_iter().find_map(|path| match std::fs::read_to_string(&path) {
        Ok(contents) => Some((path, Ok(contents))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => Some((path, Err(error.to_string()))),
    });
    let Some((path, contents)) = found else { return Ok(()) };
    let path = path.display();
    let settings = match contents.and_then(|contents| parse(ctx, &contents)) {
        Ok(settings) => settings,
        Err(reason) => {
            crate::warnings::once(
                ctx,
                format!("Warning: Could not parse global configuration file at {path}: {reason}"),
            );
            return Ok(());
        }
    };
    for entry in settings.props::<String, Value>() {
        let (name, value) = entry?;
        let problem = match setting(&name) {
            Some(setting) if setting.accepts(&value, InputSource::Shell) => {
                target.set(name, value)?;
                continue;
            }
            Some(setting) => format!("must be {}", setting.expected()),
            None if MONGOSH_ONLY.contains(&name.as_str()) => continue,
            None => "is not a known config option".to_owned(),
        };
        crate::warnings::once(ctx, format!("Warning: Ignoring config option \"{name}\" from {path}: {name} {problem}"));
    }
    Ok(())
}

/// Read Extended JSON, or the section for the shell of a YAML file.
fn parse<'js>(ctx: &Ctx<'js>, contents: &str) -> std::result::Result<Object<'js>, String> {
    let empty = || Object::new(ctx.clone()).map_err(|error| error.to_string());
    let value = if contents.trim_start().starts_with('{') {
        let parsed: Result<Value> = crate::js::call(&crate::ejson::api(ctx), "parse", (contents,));
        parsed.catch(ctx).map_err(|error| error.to_string())?
    } else {
        let documents = YamlLoader::load_from_str(contents).map_err(|error| error.to_string())?;
        let section = documents.first().map_or(&Yaml::BadValue, |document| &document["mongosh"]);
        yaml_value(ctx, section).map_err(|error| error.to_string())?
    };
    value.into_object().map_or_else(empty, Ok)
}

fn yaml_value<'js>(ctx: &Ctx<'js>, yaml: &Yaml) -> Result<Value<'js>> {
    match yaml {
        Yaml::Real(_) => yaml.as_f64().into_js(ctx),
        Yaml::Integer(number) => number.into_js(ctx),
        Yaml::String(text) => text.into_js(ctx),
        Yaml::Boolean(value) => value.into_js(ctx),
        Yaml::Array(items) => {
            let items = items.iter().map(|item| yaml_value(ctx, item)).collect::<Result<Vec<_>>>()?;
            items.into_js(ctx)
        }
        Yaml::Hash(entries) => {
            let object = Object::new(ctx.clone())?;
            for (key, value) in entries {
                if let Some(key) = key.as_str() {
                    object.set(key, yaml_value(ctx, value)?)?;
                }
            }
            Ok(object.into_value())
        }
        Yaml::Null => Ok(Value::new_null(ctx.clone())),
        Yaml::Alias(_) | Yaml::BadValue => Ok(Value::new_undefined(ctx.clone())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{engine::Engine, js::json_string};

    #[test]
    fn reads_extended_json_and_the_section_of_a_yaml_file() {
        Engine::new().unwrap().context().with(|ctx| {
            let read = |contents| parse(&ctx, contents).map(|settings| json_string(&ctx, settings).unwrap());
            assert_eq!(
                read("net:\n  port: 1\nmongosh:\n  editor: vi\n  inspectDepth: 3\n  browser: false\n").unwrap(),
                r#"{"editor":"vi","inspectDepth":3,"browser":false}"#
            );
            assert_eq!(read(r#" {"inspectDepth": {"$numberInt": "3"}}"#).unwrap(), r#"{"inspectDepth":3}"#);
            assert_eq!(read("net:\n  port: 1\n").unwrap(), "{}");
            assert_eq!(read("").unwrap(), "{}");
            assert!(read("mongosh: [").is_err());
            assert!(read("{").is_err());
        });
    }
}
