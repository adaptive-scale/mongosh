//! On-disk REPL history, legacy import, and the shell history view.

use std::{
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
};

use rquickjs::{Array, CatchResultExt};
use rustyline::history::{DefaultHistory, History};

use crate::{
    engine::{self, Engine},
    shell::config::{history_length, HISTORY_DEFAULT},
    state_file::{self, Permissions},
};

fn history_path() -> Option<PathBuf> {
    Some(state_file::shell_directory()?.join("repl_history"))
}

fn warn_history() {
    println!("\nError: Could not open history file.\nREPL session history will not be persisted.");
}

fn usable_history_path() -> Option<PathBuf> {
    let path = history_path()?;
    if path.is_dir() {
        warn_history();
        return None;
    }
    Some(path)
}

/// Like mongosh, keep commands that carry credentials out of the history.
fn is_sensitive(input: &str) -> bool {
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

fn import_mongosh_history(history: &mut DefaultHistory) -> rustyline::Result<()> {
    let Some(dir) = state_file::legacy_directory() else { return Ok(()) };
    let source = dir.join("mongosh_repl_history");
    let mut contents = Vec::new();
    match state_file::open_read(&source) {
        Ok(mut file) => file.read_to_end(&mut contents)?,
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::InvalidInput | io::ErrorKind::IsADirectory
            ) =>
        {
            return Ok(())
        }
        Err(error) => return Err(error.into()),
    };
    // Mongosh stores a newest-first plain-text list. Rustyline inserts
    // oldest-first and applies the configured limit as it goes.
    for entry in String::from_utf8_lossy(&contents).lines().rev() {
        if !is_sensitive(entry) {
            history.add(entry)?;
        }
    }
    Ok(())
}

pub(super) struct TerminalHistory {
    path: Option<PathBuf>,
}

impl TerminalHistory {
    pub(super) fn load(history: &mut DefaultHistory) -> Self {
        let path = usable_history_path().filter(|path| {
            if load_terminal_history(path, history).is_ok() {
                true
            } else {
                warn_history();
                false
            }
        });
        Self { path }
    }

    pub(super) fn record(&mut self, history: &mut DefaultHistory, input: &str, limit: usize) {
        if limit == 0 || is_sensitive(input) {
            return;
        }
        // A lower limit applies as new entries are added without clearing
        // commands that are already available for recall in this session.
        let limit = limit.max(history.len());
        let _ = history.set_max_len(limit);
        if !history.add(input).unwrap_or_default() {
            return;
        }
        if self.path.as_ref().is_some_and(|path| persist_entry(path, history, input, limit).is_err()) {
            warn_history();
            self.path = None;
        }
    }
}

fn load_terminal_history(path: &Path, history: &mut DefaultHistory) -> rustyline::Result<()> {
    match state_file::open_read(path) {
        Ok(file) => return read_snapshot(history, file),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    import_mongosh_history(history)?;
    if history.is_empty() {
        return Ok(());
    }
    let _lock = lock_history(path)?;
    // Another shell may have imported or recorded commands while we loaded the source.
    match state_file::open_read(path) {
        Ok(file) => {
            history.clear()?;
            read_snapshot(history, file)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => write_history(path, history),
        Err(error) => Err(error.into()),
    }
}

fn lock_history(path: &Path) -> io::Result<File> {
    // Lock a stable file because committing a snapshot replaces the history inode.
    state_file::lock(&path.with_extension("lock"))
}

fn persist_entry(path: &Path, history: &DefaultHistory, input: &str, limit: usize) -> rustyline::Result<()> {
    let _lock = lock_history(path)?;
    let file = match state_file::open_read(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return write_history(path, history),
        Err(error) => return Err(error.into()),
    };
    let mut persisted = DefaultHistory::new();
    persisted.set_max_len(limit)?;
    read_snapshot(&mut persisted, file)?;
    if persisted.add(input)? {
        write_history(path, &persisted)?;
    }
    Ok(())
}

fn read_snapshot(history: &mut DefaultHistory, mut file: File) -> rustyline::Result<()> {
    let mut contents = Vec::new();
    file.read_to_end(&mut contents)?;
    history.read_snapshot(String::from_utf8_lossy(&contents).as_bytes())
}

fn write_history(path: &Path, history: &DefaultHistory) -> rustyline::Result<()> {
    let mut contents = Vec::new();
    history.write_snapshot(&mut contents)?;
    Ok(state_file::replace(path, &contents, Permissions::Private)?)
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
    if normalize_piped_history(path, limit, history)?.is_none() {
        return Ok(());
    }
    let _lock = lock_history(path)?;
    history.clear()?;
    if let Some(normalized) = normalize_piped_history(path, limit, history)? {
        state_file::replace(path, &normalized, Permissions::Private)?;
    }
    Ok(())
}

fn normalize_piped_history(
    path: &Path,
    limit: usize,
    history: &mut DefaultHistory,
) -> rustyline::Result<Option<Vec<u8>>> {
    let contents = match state_file::open_read(path) {
        Ok(mut file) => {
            let mut contents = Vec::new();
            file.read_to_end(&mut contents)?;
            Some(contents)
        }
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
    Ok((contents.as_deref() != Some(normalized.as_slice())).then_some(normalized))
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
