//! Installs the packages of snippets with the npm of the user.

use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Stdio,
};

use rquickjs::{Ctx, Exception, Result};
use serde_json::{json, Map, Value as Json};

use crate::{
    errors::{self, ErrorClass},
    runtime,
    state_file::{self, Permissions},
};

const PROGRAM: &str = if cfg!(windows) { "npm.cmd" } else { "npm" };
const OLDEST_VERSION: u32 = 6;

/// The directory that npm installs snippets in.
pub(super) struct Project {
    pub directory: PathBuf,
}

impl Project {
    pub(super) fn package(&self, name: &str) -> PathBuf {
        self.directory.join("node_modules").join(name)
    }

    fn manifest(&self) -> io::Result<Map<String, Json>> {
        match state_file::read_to_string(&self.directory.join("package.json")) {
            Ok(contents) => serde_json::from_str(&contents).map_err(io::Error::other),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Map::new()),
            Err(error) => Err(error),
        }
    }

    /// The names of the installed packages.
    pub(super) fn installed(&self) -> io::Result<Vec<String>> {
        let manifest = self.manifest()?;
        let dependencies = manifest.get("dependencies").and_then(Json::as_object);
        Ok(dependencies.into_iter().flat_map(Map::keys).filter(|name| is_package_name(name)).cloned().collect())
    }

    /// Add packages to the project, or remove them from it.
    pub(super) fn edit(&self, names: &[&str], keep: bool) -> io::Result<()> {
        fs::create_dir_all(&self.directory)?;
        let mut manifest = self.manifest()?;
        if !names.is_empty() {
            let dependencies = manifest.entry("dependencies").or_insert_with(|| json!({}));
            let dependencies = dependencies.as_object_mut().ok_or(io::ErrorKind::InvalidData)?;
            for name in names {
                if keep {
                    dependencies.insert((*name).to_owned(), json!("*"));
                } else {
                    dependencies.shift_remove(*name);
                }
            }
        }
        let contents = serde_json::to_vec_pretty(&manifest)?;
        state_file::replace(&self.directory.join("package.json"), &contents, Permissions::Private)
    }

    /// Run npm and return what it prints. With `lenient`, it can end with an error.
    pub(super) fn run(&self, ctx: &Ctx<'_>, registry: &str, args: &[&str], lenient: bool) -> Result<String> {
        self.require_npm(ctx)?;
        self.edit(&[], true).map_err(|error| Exception::throw_message(ctx, &error.to_string()))?;
        let registry = format!("--registry={registry}");
        // Installing a snippet must not run any of its code.
        let mut all = vec!["--no-package-lock", "--ignore-scripts", "--loglevel=notice", registry.as_str()];
        all.extend_from_slice(args);
        let output = execute(ctx, &self.directory, &all)?
            .map_err(|error| Exception::throw_message(ctx, &format!("Cannot run npm: {error}")))?;
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        if lenient || output.status.success() {
            return Ok(stdout);
        }
        let code = output.status.code().map_or_else(|| "null".to_owned(), |code| code.to_string());
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(Exception::throw_message(
            ctx,
            &format!("Command failed: npm {} with exit code {code}: {stderr} {stdout}", all.join(" ")),
        ))
    }

    fn require_npm(&self, ctx: &Ctx<'_>) -> Result<()> {
        let version = execute(ctx, Path::new("."), &["--version"])?.ok();
        let major =
            version.and_then(|output| String::from_utf8(output.stdout).ok()?.trim().split('.').next()?.parse().ok());
        if major.is_some_and(|major: u32| major >= OLDEST_VERSION) {
            return Ok(());
        }
        Err(errors::thrown(
            ctx,
            ErrorClass::MongoshRuntimeError,
            "Installing snippets needs npm, which is part of Node.js (https://nodejs.org). Install it and make sure that npm is in your PATH",
        ))
    }
}

/// Run npm until it ends or Ctrl-C stops it.
fn execute(ctx: &Ctx<'_>, directory: &Path, args: &[&str]) -> Result<io::Result<std::process::Output>> {
    let mut command = tokio::process::Command::new(PROGRAM);
    command.args(args).current_dir(directory).stdin(Stdio::null()).kill_on_drop(true);
    runtime::block_on(async { command.output().await }).map_err(|_| runtime::throw_interrupted(ctx))
}

/// Whether npm reads a name from a list as the name of a package, and not as an
/// option or a path.
pub(super) fn is_package_name(name: &str) -> bool {
    let is_part = |part: &str| {
        part.starts_with(|ch: char| ch.is_ascii_alphanumeric())
            && part.chars().all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '~'))
    };
    match name.strip_prefix('@') {
        Some(scoped) => scoped.split_once('/').is_some_and(|(scope, name)| is_part(scope) && is_part(name)),
        None => is_part(name),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_cannot_be_options_or_paths() {
        for name in ["lodash", "@mongosh/snippet-resumetoken", "a.b_c~d"] {
            assert!(is_package_name(name), "{name}");
        }
        for name in ["", "--global", "../up", "@scope", "@../x", "a/b", "@a/b/c", "a b", "https://x"] {
            assert!(!is_package_name(name), "{name}");
        }
    }

    #[test]
    fn packages_are_added_to_and_removed_from_the_project() {
        let directory = std::env::temp_dir().join(format!("mongo-sh-snippets-{}", std::process::id()));
        let project = Project { directory: directory.clone() };
        assert!(project.installed().unwrap().is_empty());
        project.edit(&["one", "@scope/two"], true).unwrap();
        project.edit(&["one"], false).unwrap();
        assert_eq!(project.installed().unwrap(), ["@scope/two"]);
        fs::remove_dir_all(directory).unwrap();
    }
}
