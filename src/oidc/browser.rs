//! Opening the user's browser.

use std::process::Stdio;

use tokio::process::Command;

use super::OidcError;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Browser {
    Disabled,
    /// A command for the system's shell, which gets the URL as its last argument.
    Command(String),
}

fn command(browser: Option<&Browser>, url: &str) -> (String, Vec<String>) {
    let strings = |arguments: &[&str]| arguments.iter().map(|&argument| argument.to_owned()).collect();
    if let Some(Browser::Command(command)) = browser {
        // The URL is one of the shell's own, without characters that need quotes.
        let line = format!("{command} {url}");
        return if cfg!(windows) {
            ("cmd.exe".to_owned(), strings(&["/d", "/s", "/c", &format!("\"{line}\"")]))
        } else {
            ("/bin/sh".to_owned(), strings(&["-c", &line]))
        };
    }
    if cfg!(windows) {
        ("rundll32.exe".to_owned(), strings(&["url.dll,FileProtocolHandler", url]))
    } else if cfg!(target_os = "macos") {
        ("open".to_owned(), strings(&[url]))
    } else {
        ("xdg-open".to_owned(), strings(&[url]))
    }
}

/// Open a local URL. This only returns when that fails.
pub(super) async fn open(browser: Option<&Browser>, url: &str) -> OidcError {
    let (program, arguments) = command(browser, url);
    let mut process = Command::new(&program);
    #[cfg(unix)]
    {
        process.args(&arguments);
        // Ctrl-C in the shell must not close a browser that this starts.
        process.process_group(0);
    }
    #[cfg(windows)]
    for argument in &arguments {
        process.raw_arg(argument);
    }
    process.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let reason = match process.spawn() {
        Ok(mut child) => match child.wait().await {
            // The browser has the page now, or shows its own error.
            Ok(status) if status.success() => return std::future::pending().await,
            Ok(status) => {
                let code = status.code().map_or_else(|| "null".to_owned(), |code| code.to_string());
                format!("exit code {code}")
            }
            Err(error) => format!("'{error}'"),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => format!("'spawn {program} ENOENT'"),
        Err(error) => format!("'{error}'"),
    };
    let line: Vec<_> = std::iter::once(program).chain(arguments).collect();
    let line = mongodb::bson::Bson::from(line).into_relaxed_extjson();
    OidcError::new(format!("Opening browser failed with {reason} ({line})"))
}
