//! The `snippet` command: scripts from npm that extend the shell.
//!
//! The list of snippets is only fetched for a `snippet` command, not at each start.

use std::{cell::RefCell, path::PathBuf, rc::Rc};

use rquickjs::{function::Rest, Array, Coerced, Ctx, Exception, Result, Value};

use crate::{
    errors::{self, ErrorClass},
    js::{js_state, object, state},
    process, runtime, settings,
};

mod index;
mod npm;

use index::{Repository, Snippet};

const HELP: &str = "\
snippet <command> [args...]

  snippet install <name>     Install a new snippet
  snippet uninstall <name>   Remove an installed snippet
  snippet update             Get the latest versions of installed snippets
  snippet search             List available snippets
  snippet ls                 List installed snippets
  snippet outdated           List outdated snippets
  snippet help               Show this text
  snippet help <name>        Show information about a specific snippet
  snippet info               Show information about the snippet repository
  snippet refresh            Clear and refresh the snippet metadata cache
  snippet load-all           Load all available snippets using load()
";

const COMMANDS: &[&str] = &["update", "search", "ls", "outdated", "info", "refresh", "load-all"];
/// The commands that take the names of snippets.
const NAME_COMMANDS: &[&str] = &["install", "uninstall", "help"];

type Repositories = Rc<Vec<Repository>>;

#[derive(Default)]
struct Snippets {
    repositories: RefCell<Option<Repositories>>,
}

js_state!('static Snippets);

pub(crate) fn register(ctx: &Ctx<'_>) -> Result<()> {
    crate::js::install(ctx, Snippets::default())
}

fn snippets(repositories: &[Repository]) -> impl Iterator<Item = &Snippet> {
    repositories.iter().flat_map(|repository| &repository.index)
}

fn directory(ctx: &Ctx<'_>) -> Result<PathBuf> {
    let directory = crate::state_file::shell_directory()
        .ok_or_else(|| Exception::throw_message(ctx, "Snippets need a home directory"))?;
    Ok(directory.join("snippets"))
}

fn project(ctx: &Ctx<'_>) -> Result<npm::Project> {
    Ok(npm::Project { directory: directory(ctx)? })
}

fn sources(ctx: &Ctx<'_>) -> Result<Vec<String>> {
    let urls: String = settings::user(ctx).get("snippetIndexSourceURLs")?;
    Ok(urls.split(';').filter(|url| !url.is_empty()).map(str::to_owned).collect())
}

fn runtime_error(ctx: &Ctx<'_>, message: impl Into<String>) -> rquickjs::Error {
    errors::thrown(ctx, ErrorClass::MongoshRuntimeError, message)
}

/// The lists that are on this machine.
fn known(ctx: &Ctx<'_>) -> Option<Repositories> {
    let state = state::<Snippets>(ctx);
    let mut repositories = state.repositories.borrow_mut();
    if repositories.is_none() {
        let path = directory(ctx).ok()?.join("index.bson.br");
        *repositories = path.exists().then(|| index::cached(&path, &sources(ctx).ok()?).map(Rc::new)).flatten();
    }
    repositories.clone()
}

/// The lists of every repository. Old lists are used while new ones are on their way.
fn repositories(ctx: &Ctx<'_>, refresh: bool) -> Result<Repositories> {
    let path = directory(ctx)?.join("index.bson.br");
    let sources = sources(ctx)?;
    if sources.is_empty() {
        return Err(runtime_error(ctx, "Snippets are turned off, because snippetIndexSourceURLs is empty"));
    }
    if !refresh {
        if let Some(known) = known(ctx) {
            if index::is_old(&path) {
                runtime::shared().spawn(async move { index::fetch(&path, &sources).await.is_ok() });
            }
            return Ok(known);
        }
    }
    std::fs::create_dir_all(directory(ctx)?).map_err(|error| Exception::throw_message(ctx, &error.to_string()))?;
    let fetched = runtime::block_on(index::fetch(&path, &sources)).map_err(|_| runtime::throw_interrupted(ctx))?;
    let fetched = Rc::new(fetched.map_err(|message| runtime_error(ctx, message))?);
    state::<Snippets>(ctx).repositories.replace(Some(fetched.clone()));
    Ok(fetched)
}

pub(crate) fn command(ctx: Ctx<'_>, Rest(args): Rest<Coerced<String>>) -> Result<String> {
    let args: Vec<&str> = args.iter().map(|arg| arg.0.trim()).filter(|arg| !arg.is_empty()).collect();
    let (command, names) = args.split_first().map_or(("undefined", &[][..]), |(command, names)| (*command, names));
    match command {
        "help" => names.first().map_or_else(|| Ok(HELP.to_owned()), |name| describe(&ctx, name)),
        "refresh" => repositories(&ctx, true).map(|_| "Done!".to_owned()),
        "install" => install(&ctx, names),
        "uninstall" | "update" => change(&ctx, command, names).map(|_| "Done!".to_owned()),
        "ls" => list(&ctx, &["ls", "--depth=0"]),
        "outdated" => list(&ctx, &["outdated"]),
        "search" => search(&ctx),
        "info" => Ok(repositories(&ctx, false)?
            .iter()
            .map(|Repository { source_url, metadata, .. }| {
                let homepage = &metadata.homepage;
                format!("Snippet repository URL:      {source_url}\n  -->  Homepage:             {homepage}\n")
            })
            .collect::<Vec<_>>()
            .join("\n")),
        "load-all" => load_all(&ctx).map(|()| "All installed snippets loaded".to_owned()),
        _ => Ok(format!("Unknown command \"{command}\". Run 'snippet help' to list all available commands.")),
    }
}

fn find(ctx: &Ctx<'_>, repositories: &[Repository], name: &str) -> Result<Snippet> {
    let found =
        snippets(repositories).find(|snippet| snippet.snippet_name == name && npm::is_package_name(&snippet.name));
    found
        .cloned()
        .ok_or_else(|| errors::thrown(ctx, ErrorClass::MongoshInvalidInputError, format!("Unknown snippet \"{name}\"")))
}

fn describe(ctx: &Ctx<'_>, name: &str) -> Result<String> {
    let snippet = find(ctx, &repositories(ctx, false)?, name)?;
    if snippet.readme.is_empty() {
        return Err(runtime_error(ctx, format!("No help information available for \"{name}\"")));
    }
    Ok(snippet.readme)
}

fn search(ctx: &Ctx<'_>) -> Result<String> {
    let rows = Array::new(ctx.clone())?;
    for (row, snippet) in snippets(&repositories(ctx, false)?).enumerate() {
        let Snippet { snippet_name, version, description, .. } = snippet;
        rows.set(row, object!(ctx; "name" => snippet_name, "version" => version, "description" => description))?;
    }
    crate::shell::output::table::render(ctx, rows.as_object())
}

/// Run npm for the named snippets and return them.
fn change(ctx: &Ctx<'_>, command: &str, names: &[&str]) -> Result<Vec<Snippet>> {
    let repositories = repositories(ctx, false)?;
    let chosen = names.iter().map(|name| find(ctx, &repositories, name)).collect::<Result<Vec<_>>>()?;
    let packages: Vec<_> = chosen.iter().map(|snippet| snippet.name.as_str()).collect();
    let project = project(ctx)?;
    let npm_names: Vec<String> = chosen
        .iter()
        .map(|snippet| match (command, &snippet.install_spec) {
            ("install", Some(version)) => format!("{}@{version}", snippet.name),
            ("install", None) => format!("{}@*", snippet.name),
            _ => snippet.name.clone(),
        })
        .collect();
    process::print_line!("Running {command}...");
    let args: Vec<&str> = [command, "--save"].into_iter().chain(npm_names.iter().map(String::as_str)).collect();
    project.run(ctx, &registry(ctx)?, &args, false)?;
    // npm has written its version ranges. Later updates must not be limited by those.
    project
        .edit(&packages, command != "uninstall")
        .map_err(|error| Exception::throw_message(ctx, &error.to_string()))?;
    Ok(chosen)
}

fn registry(ctx: &Ctx<'_>) -> Result<String> {
    settings::user(ctx).get("snippetRegistryURL")
}

fn install(ctx: &Ctx<'_>, names: &[&str]) -> Result<String> {
    let installed = change(ctx, "install", names)?;
    let names = names.join(",");
    if !installed.is_empty()
        && process::confirm(ctx, &format!("Installed new snippets {names}. Do you want to load them now? [Y/n]"))?
    {
        for snippet in &installed {
            load(ctx, &snippet.name)?;
        }
    }
    Ok(format!("Finished installing snippets: {names}"))
}

/// What npm prints about the installed packages, with the names of the snippets.
fn list(ctx: &Ctx<'_>, args: &[&str]) -> Result<String> {
    let repositories = repositories(ctx, false)?;
    let output = project(ctx)?.run(ctx, &registry(ctx)?, args, true)?;
    let (first, packages) = output.split_once('\n').unwrap_or((&output, ""));
    let packages = snippets(&repositories).fold(packages.to_owned(), |text, snippet| {
        text.replace(&snippet.name, &format!("mongosh:{}", snippet.snippet_name))
    });
    Ok(format!("{first}\n{packages}"))
}

fn load(ctx: &Ctx<'_>, package: &str) -> Result<()> {
    let path = project(ctx)?.package(package);
    let file = crate::node::resolve_path(ctx, &path.to_string_lossy())?;
    crate::shell::load_file(ctx, &file).map(drop)
}

fn load_all(ctx: &Ctx<'_>) -> Result<()> {
    let installed = project(ctx)?.installed();
    for name in installed.map_err(|error| Exception::throw_message(ctx, &error.to_string()))? {
        load(ctx, &name)?;
    }
    Ok(())
}

/// Load the installed snippets when an interactive shell starts.
pub(crate) fn autoload(ctx: &Ctx<'_>) -> Result<()> {
    let has_snippets = directory(ctx).is_ok_and(|directory| directory.join("package.json").exists());
    if has_snippets && settings::enabled(ctx, "snippetAutoload") {
        load_all(ctx)?;
    }
    Ok(())
}

/// Add the advice of a snippet to the message of an error that the snippet solves.
pub(crate) fn advise(ctx: &Ctx<'_>, thrown: &Value<'_>) -> Result<()> {
    let Some(error) = thrown.as_object().filter(|value| value.is_error()) else { return Ok(()) };
    let Some(repositories) = known(ctx) else { return Ok(()) };
    let message = error.get::<_, Coerced<String>>("message")?.0;
    let advice = snippets(&repositories).find_map(|snippet| snippet.advice(&message));
    match advice {
        Some(advice) => error.set("message", format!("{message} ({advice})")),
        None => Ok(()),
    }
}

/// Complete `snippet <command> <name>`, given the words after `snippet`.
pub(crate) fn complete(ctx: &Ctx<'_>, words: &[&str]) -> Vec<String> {
    let starting_with =
        |partial: &str, names: Vec<String>| names.into_iter().filter(|name| name.starts_with(partial)).collect();
    match words {
        [partial] => {
            starting_with(partial, [NAME_COMMANDS, COMMANDS].concat().into_iter().map(str::to_owned).collect())
        }
        [command, .., partial] if NAME_COMMANDS.contains(command) => {
            let names = known(ctx).map(|known| snippets(&known).map(|snippet| snippet.snippet_name.clone()).collect());
            starting_with(partial, names.unwrap_or_default())
        }
        _ => Vec::new(),
    }
}
