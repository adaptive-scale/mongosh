//! On-disk REPL history, legacy import, and the shell history view.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use rquickjs::{Array, CatchResultExt};
use rustyline::history::{DefaultHistory, History};

use crate::{
    engine::{self, Engine},
    shell::config::{history_length, HISTORY_DEFAULT},
};

fn history_path() -> Option<PathBuf> {
    Some(crate::state_dir()?.join("repl_history"))
}

pub(super) fn warn_history() {
    println!("\nError: Could not open history file.\nREPL session history will not be persisted.");
}

pub(super) fn usable_history_path() -> Option<PathBuf> {
    let path = history_path()?;
    if path.is_dir() {
        warn_history();
        return None;
    }
    Some(path)
}

/// Like mongosh, keep commands that carry credentials out of the history.
pub(super) fn is_sensitive(input: &str) -> bool {
    const WORDS: &[&str] =
        &["createUser", "auth", "updateUser", "changeUserPassword", "connect", "Mongo", "passwordPrompt"];
    if ["mongodb://", "mongodb+srv://"].into_iter().any(|scheme| {
        input.match_indices(scheme).any(|(index, _)| {
            input[index + scheme.len()..]
                .split(|c: char| c.is_whitespace() || matches!(c, '/' | '?' | '\'' | '"'))
                .next()
                .is_some_and(|authority| authority.contains('@'))
        })
    }) {
        return true;
    }
    WORDS.iter().any(|word| {
        input.match_indices(word).any(|(at, _)| {
            let before = input[..at].chars().next_back();
            let after = input[at + word.len()..].chars().next();
            let boundary = |c: Option<char>| c.is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
            boundary(before) && boundary(after)
        })
    })
}

pub(super) fn import_mongosh_history(history: &mut DefaultHistory) -> rustyline::Result<()> {
    let Some(dir) = crate::mongosh_state_dir() else { return Ok(()) };
    let source = dir.join("mongosh_repl_history");
    if !source.is_file() {
        return Ok(());
    }
    let contents = fs::read(&source)?;
    // Mongosh stores a newest-first plain-text list. Rustyline inserts
    // oldest-first and applies the configured limit as it goes.
    for entry in String::from_utf8_lossy(&contents).lines().rev() {
        if !is_sensitive(entry) {
            history.add(entry)?;
        }
    }
    Ok(())
}

pub(super) fn prepare_piped_history(engine: &Engine) {
    let Some(path) = usable_history_path() else { return };
    let mut history = DefaultHistory::new();
    if read_piped_history(&path, configured_history_length(engine), &mut history).is_err() {
        warn_history();
    }
    snapshot_history(engine, &history);
}

fn read_piped_history(path: &Path, limit: usize, history: &mut DefaultHistory) -> rustyline::Result<()> {
    let contents = match fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => Some(fs::read(path)?),
        Ok(_) => return Err(io::Error::other("history is not a regular file").into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };

    history.ignore_dups(false)?;
    history.set_max_len(limit)?;
    if let Some(contents) = &contents {
        let mut loaded = DefaultHistory::new();
        loaded.ignore_dups(false)?;
        loaded.set_max_len(usize::MAX)?;
        loaded.read_snapshot(String::from_utf8_lossy(contents).as_bytes())?;
        for entry in loaded.iter().filter(|entry| !is_sensitive(entry)) {
            history.add(entry)?;
        }
    } else {
        import_mongosh_history(history)?;
    }

    let mut normalized = Vec::new();
    if !history.is_empty() {
        history.write_snapshot(&mut normalized)?;
    }
    if contents.as_deref() != Some(normalized.as_slice()) {
        crate::state_file::replace(path, &normalized, true)?;
    }
    Ok(())
}

pub(super) fn configured_history_length(engine: &Engine) -> usize {
    engine.context().with(|ctx| {
        let length = history_length(&ctx).catch(&ctx).unwrap_or(f64::from(HISTORY_DEFAULT));
        if length.is_nan() {
            usize::MAX
        } else {
            length as usize
        }
    })
}

pub(super) fn snapshot_history(engine: &Engine, history: &DefaultHistory) {
    engine.context().with(|ctx| {
        let result = (|| {
            let entries = Array::new(ctx.clone())?;
            // The reference excludes the current input, which is the newest entry.
            for entry in history.iter().take(history.len().saturating_sub(1)).filter(|entry| !is_sensitive(entry)) {
                let line = entry.lines().map(str::trim).collect::<Vec<_>>().join(" ");
                entries.set(entries.len(), line)?;
            }
            engine::msh(&ctx).set("replHistory", entries)
        })();
        let _ = result.catch(&ctx);
    });
}
