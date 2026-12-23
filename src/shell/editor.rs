//! The `edit` command: change code in an external editor.

use std::{
    cell::RefCell,
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Command, ExitStatus},
};

use rquickjs::{Ctx, Exception, Object, Result, Value};

use super::evaluate::{evaluate, Input};
use crate::{
    js::{call, js_state, state, Builtin},
    process,
};

#[derive(Default)]
struct EditorState {
    /// What the last editor session left in its file.
    content: RefCell<String>,
    /// The argument of the last `edit` that had one.
    argument: RefCell<String>,
    /// Code for the next prompt.
    input: RefCell<Option<String>>,
}

js_state!('static EditorState);

pub(super) fn register(ctx: &Ctx<'_>) -> Result<()> {
    crate::js::install(ctx, EditorState::default())
}

/// The edited code, which the prompt offers as its next input.
pub(crate) fn take_input(ctx: &Ctx<'_>) -> Option<String> {
    state::<EditorState>(ctx).input.take()
}

pub(super) fn edit(ctx: &Ctx<'_>, argument: &str) -> Result<()> {
    process::print_line!("Opening an editor...");
    let Some(editor) = configured(ctx)? else {
        return Err(Exception::throw_message(ctx, "Command failed with an error: please define an external editor"));
    };
    let state = state::<EditorState>(ctx);
    if !argument.is_empty() {
        argument.clone_into(&mut state.argument.borrow_mut());
    }
    let content = if argument.is_empty() { state.content.borrow().clone() } else { source_of(ctx, argument)? };
    let failed = |error: io::Error| Exception::throw_message(ctx, &format!("Cannot edit a temporary file: {error}"));
    let file = TemporaryFile::create(extension(&editor), &content).map_err(failed)?;
    let status = open(&editor, &file.0).map_err(failed)?;
    if !status.success() {
        let name = file.0.file_name().unwrap_or_default().to_string_lossy();
        let code = status.code().map_or_else(|| "null".to_owned(), |code| code.to_string());
        return Err(Exception::throw_message(
            ctx,
            &format!("Command '{editor} {name}' failed with an exit code {code}"),
        ));
    }
    let edited = fs::read_to_string(&file.0).map_err(failed)?;
    let argument = state.argument.borrow();
    let code = edited.trim_end();
    *state.input.borrow_mut() =
        Some(if is_reference(&argument) { format!("{argument} = {code}") } else { code.to_owned() });
    *state.content.borrow_mut() = edited;
    Ok(())
}

fn configured(ctx: &Ctx<'_>) -> Result<Option<String>> {
    let setting: Option<String> = crate::settings::user(ctx).get("editor")?;
    Ok(setting.or_else(|| std::env::var("EDITOR").ok()).filter(|editor| !editor.is_empty()))
}

/// The value of a variable or property, or the code itself.
fn source_of<'js>(ctx: &Ctx<'js>, code: &str) -> Result<String> {
    if !is_reference(code) {
        return Ok(code.to_owned());
    }
    let value = evaluate(ctx, Input::Eval(code)).map_err(|thrown| ctx.throw(thrown))?;
    if let Some(function) = value.as_function() {
        return call(function, "toString", ());
    }
    let json: Value = call(&Builtin::JSON.get::<Object>(ctx)?, "stringify", (value, Value::new_null(ctx.clone()), 2))?;
    Ok(json.get::<Option<String>>()?.unwrap_or_default())
}

/// Whether the code names something that the edited value can be assigned to.
fn is_reference(code: &str) -> bool {
    code.split('.').all(|name| {
        name.starts_with(|ch: char| ch.is_alphabetic() || matches!(ch, '_' | '$'))
            && name.chars().all(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '$'))
    })
}

/// The MongoDB extension of VS Code runs `.mongodb` files.
fn extension(editor: &str) -> &'static str {
    let program = editor.split_whitespace().next().unwrap_or_default();
    let name = program.rsplit(['/', '\\']).next().unwrap_or_default();
    if !matches!(name.trim_end_matches(".exe"), "code" | "Code") {
        return "js";
    }
    let extensions = crate::state_file::home_directory().map(|home| home.join(".vscode").join("extensions"));
    let installed = extensions.and_then(|directory| fs::read_dir(directory).ok()).is_some_and(|entries| {
        entries.flatten().any(|entry| entry.file_name().to_string_lossy().contains("mongodb.mongodb-vscode"))
    });
    if installed {
        "mongodb"
    } else {
        "js"
    }
}

/// Run the editor through a shell, because its setting can have arguments.
fn open(editor: &str, file: &Path) -> io::Result<ExitStatus> {
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    let command = format!("{editor} {name}");
    #[cfg(unix)]
    let mut shell = {
        let mut shell = Command::new("/bin/sh");
        shell.arg("-c").arg(command);
        shell
    };
    #[cfg(windows)]
    let mut shell = {
        use std::os::windows::process::CommandExt;
        let mut shell = Command::new("cmd");
        shell.raw_arg(format!("/d /s /c \"{command}\""));
        shell
    };
    shell.current_dir(file.parent().unwrap_or(Path::new("."))).status()
}

/// A file that only the user can read. It is deleted when the editor is done.
struct TemporaryFile(PathBuf);

impl TemporaryFile {
    fn create(extension: &str, content: &str) -> io::Result<Self> {
        let name = format!("edit-{}.{extension}", mongodb::bson::oid::ObjectId::new());
        let path = std::env::temp_dir().join(name);
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&path)?;
        let temporary = Self(path);
        file.write_all(content.as_bytes())?;
        Ok(temporary)
    }
}

impl Drop for TemporaryFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::{extension, is_reference};

    #[test]
    fn only_names_and_properties_are_assigned_to() {
        for code in ["foo", "$x", "_a.b2.c", "größe"] {
            assert!(is_reference(code), "{code}");
        }
        for code in ["", "5", "-1", "a = 5", "a b", "f()", "a[0]", "a.", "function f() {}"] {
            assert!(!is_reference(code), "{code}");
        }
    }

    #[test]
    fn other_editors_get_a_js_file() {
        for editor in ["vi", "/usr/bin/vscode-like", "nano --code"] {
            assert_eq!(extension(editor), "js", "{editor}");
        }
    }
}
