//! mongo-sh: a MongoDB shell compatible with mongosh, written in Rust.

mod bson_bindings;
mod cli;
mod collection;
mod command;
mod connection_string;
mod convert;
mod cursor;
mod database;
mod ejson;
mod engine;
mod errors;
mod help;
mod inspect;
mod js;
mod lexer;
mod locale;
mod mongo;
mod native;
mod repl;
mod replica_set;
mod runtime_globals;
mod scheduler;
mod session;
mod sharding;
mod shell;
mod shell_core;
mod terminal_color;
mod timers;
mod tls;
mod write_batch;

use std::io::{IsTerminal, Write};

use rquickjs::{CatchResultExt, Ctx, Object, Value};

use engine::Engine;

pub fn os_hostname() -> String {
    std::env::var("HOSTNAME")
        .ok()
        .filter(|h| !h.is_empty())
        .or_else(|| {
            std::process::Command::new("hostname")
                .output()
                .ok()
                .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
                .filter(|h| !h.is_empty())
        })
        .unwrap_or_else(|| "localhost".to_string())
}

pub fn home_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|home| !home.is_empty())
        .map(std::path::PathBuf::from)
}

/// Where the shell keeps its history and settings: ~/.mongodb/mongo-sh.
pub fn state_dir() -> Option<std::path::PathBuf> {
    Some(home_dir()?.join(".mongodb").join("mongo-sh"))
}

fn mongosh_state_dir() -> Option<std::path::PathBuf> {
    Some(home_dir()?.join(".mongodb").join("mongosh"))
}

fn build_info() -> String {
    format!(
        "{{\n  \"version\": \"{}\",\n  \"distributionKind\": \"compiled\",\n  \"buildArch\": \"{}\",\n  \"buildPlatform\": \"{}\",\n  \"buildTarget\": \"{}-{}\",\n  \"runtime\": \"QuickJS (rquickjs)\",\n  \"driver\": \"mongodb (Rust)\"\n}}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::ARCH,
        std::env::consts::OS,
        std::env::consts::OS,
        std::env::consts::ARCH,
    )
}

/// How a script (--eval, file) reports an error it did not catch.
pub fn describe_error<'js>(ctx: &Ctx<'js>, thrown: Value<'js>) -> String {
    errors::format::uncaught(ctx.clone(), thrown)
        .catch(ctx)
        .unwrap_or_else(|_| "Error: failed to format an error".to_string())
}

/// How the interactive shell reports an error thrown by a line.
pub fn describe_error_interactive<'js>(ctx: &Ctx<'js>, thrown: Value<'js>) -> String {
    errors::format::interactive(ctx.clone(), thrown)
        .catch(ctx)
        .unwrap_or_else(|_| "Uncaught Error: failed to format an error".to_string())
}

/// Print the result of an evaluation; returns false when there was nothing
/// to print (the value was `undefined`).
pub fn print_result_or_nothing<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> Result<bool, Value<'js>> {
    let formatted = shell::output::format_result(ctx, value).map_err(|error| engine::thrown_value(ctx, error))?;
    match formatted {
        Some(text) => {
            let mut out = std::io::stdout().lock();
            if writeln!(out, "{text}").is_err() || out.flush().is_err() {
                std::process::exit(0);
            }
            Ok(true)
        }
        None => Ok(false),
    }
}

/// Print the result of an evaluation; `undefined` prints nothing.
pub fn print_result<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> Result<(), Value<'js>> {
    print_result_or_nothing(ctx, value).map(|_| ())
}

fn fail<'js>(ctx: &Ctx<'js>, thrown: Value<'js>, json: bool) -> i32 {
    if json {
        // --json reports errors as Extended JSON on stdout.
        let text = errors::format::json(ctx.clone(), thrown).catch(ctx).unwrap_or_default();
        println!("{text}");
    } else {
        eprintln!("{}", describe_error(ctx, thrown));
    }
    1
}

fn run(cli: cli::Cli) -> i32 {
    if let Err(message) = cli.validate() {
        eprintln!("{message}");
        return 1;
    }
    let interactive = cli.shell || (cli.evals.is_empty() && cli.files.is_empty());
    let stdout_tty = std::io::stdout().is_terminal();
    let stdin_tty = std::io::stdin().is_terminal();
    let colors = terminal_color::enabled(stdout_tty);

    // The command line's TLS options that hold for every connection. A
    // certificate selector is looked up now, so a bad one fails at startup.
    let disabled_protocols = match cli.tls_disabled_protocols.as_deref().map(tls::DisabledProtocols::parse) {
        None => tls::DisabledProtocols::default(),
        Some(Ok(disabled)) => disabled,
        Some(Err(message)) => {
            eprintln!("MongoshInvalidInputError: {message}");
            return 1;
        }
    };
    let client_cert = match cli.tls_certificate_selector.as_deref().map(tls::resolve_selector) {
        None => None,
        Some(Ok(cert)) => Some(cert),
        Some(Err(err)) => {
            eprintln!("{err}");
            return 1;
        }
    };
    tls::set_process_options(tls::ProcessOptions { disabled_protocols, client_cert, fips: cli.tls_fips_mode });

    let mut conn = None;
    if !cli.nodb {
        let mut built = match cli::build_conn_string(&cli) {
            Ok(conn) => conn,
            Err(message) => {
                if message.starts_with("Protocol and host list are required in ") {
                    eprintln!("MongoParseError: {message}");
                } else {
                    eprintln!("{message}");
                }
                return 1;
            }
        };
        if built.username.as_deref().is_none_or(str::is_empty)
            && cli.password.as_ref().is_some_and(|password| !password.is_empty())
        {
            let hint = if cli.port.is_none() { " (did you mean '--port' instead of '-p'?)" } else { "" };
            eprintln!("MongoshInvalidInputError: [COMMON-10001] Invalid connection information: Password specified but no username provided{hint}");
            return 1;
        }
        let can_prompt = built.username.as_ref().is_some_and(|username| !username.is_empty());
        if cli.password_prompt && can_prompt || built.needs_password() {
            match native::read_password("Enter password: ") {
                Ok(password) => built.password = Some(password),
                Err(err) => {
                    eprintln!("Error: could not read password: {err}");
                    return 1;
                }
            }
        }
        if built.tls_key_needs_password() {
            match rpassword::prompt_password("Enter TLS key file password: ") {
                Ok(password) => built.set_tls_key_password(&password),
                Err(err) => {
                    eprintln!("Error: could not read password: {err}");
                    return 1;
                }
            }
        }
        conn = Some(built);
    }

    let engine = match Engine::new() {
        Ok(engine) => engine,
        Err(message) => {
            eprintln!("mongo-sh: {message}");
            return 1;
        }
    };

    let json = cli.json.clone();
    let setup = engine.context().with(|ctx| -> Result<(), i32> {
        let config = Object::new(ctx.clone()).map_err(|_| 1)?;
        config.set("interactive", interactive).map_err(|_| 1)?;
        config.set("quiet", cli.quiet).map_err(|_| 1)?;
        config.set("colors", colors).map_err(|_| 1)?;
        config.set("isTTY", stdout_tty).map_err(|_| 1)?;
        if let Some(mode) = &json {
            config.set("json", mode.as_str()).map_err(|_| 1)?;
        }
        if let Some(deep) = cli.deep_inspect {
            config.set("deepInspect", deep).map_err(|_| 1)?;
        }
        if let Some(version) = &cli.api_version {
            let api = Object::new(ctx.clone()).map_err(|_| 1)?;
            api.set("version", version.as_str()).map_err(|_| 1)?;
            api.set("strict", cli.api_strict.unwrap_or(false)).map_err(|_| 1)?;
            api.set("deprecationErrors", cli.api_deprecation_errors.unwrap_or(false)).map_err(|_| 1)?;
            config.set("serverApi", api).map_err(|_| 1)?;
        }
        if let Err(error) = shell::config::setup(&ctx, config) {
            return Err(fail(&ctx, engine::thrown_value(&ctx, error), false));
        }
        if let Some(conn) = &conn {
            if let Err(error) = shell::connect_initial(&ctx, conn.to_uri(), conn.to_redacted()) {
                return Err(fail(&ctx, engine::thrown_value(&ctx, error), json.is_some()));
            }
        }
        Ok(())
    });
    if let Err(code) = setup {
        native::shutdown();
        return code;
    }

    let _title = terminal_color::Title::set(stdout_tty);
    let mut code = 0;
    if !interactive && !cli.quiet && (cli.quiet_explicit || cli.verbose) {
        engine.context().with(|ctx| {
            if let Ok(banner) = shell::interactive::banner(&ctx) {
                println!("{banner}");
            }
        });
    }
    if !cli.evals.is_empty() || !cli.files.is_empty() {
        code = engine.context().with(|ctx| {
            if let Err(error) = scheduler::begin_script(&ctx) {
                return fail(&ctx, engine::thrown_value(&ctx, error), json.is_some());
            }
            // Only the result of the last --eval is printed.
            let mut last: Option<Value> = None;
            for script in &cli.evals {
                match engine::evaluate(&ctx, engine::Input::Eval(script)) {
                    Ok(value) => last = Some(value),
                    Err(thrown) => return fail(&ctx, thrown, json.is_some()),
                }
                crate::scheduler::drain_jobs(&ctx);
            }
            if let Some(value) = last {
                if let Err(thrown) = print_result(&ctx, value) {
                    return fail(&ctx, thrown, json.is_some());
                }
            }
            for file in &cli.files {
                if let Err(error) = shell::load_file(&ctx, file) {
                    return fail(&ctx, engine::thrown_value(&ctx, error), json.is_some());
                }
            }
            if let Err(error) = scheduler::finish_script(&ctx) {
                if json.is_some() {
                    return fail(&ctx, error.thrown, true);
                }
                let diagnostic =
                    errors::format::script_task_error(&ctx, error.thrown.clone(), error.unhandled_rejection)
                        .catch(&ctx)
                        .unwrap_or_else(|_| describe_error(&ctx, error.thrown));
                eprintln!("{diagnostic}");
                return 1;
            }
            0
        });
    }

    if code == 0 && interactive {
        code = repl::run(&engine, repl::Options { quiet: cli.quiet, norc: cli.norc, stdin_tty });
    }

    let _ = std::io::stdout().flush();
    native::shutdown();
    code
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cli = match cli::parse(&args) {
        Ok(cli) => cli,
        Err(message) => {
            // Same shape as mongosh: the problem, then the usage text.
            eprint!("MongoshUnimplementedError: [COMMON-10001]   {message}\n        {}", cli::USAGE);
            std::process::exit(1);
        }
    };
    for warning in &cli.warnings {
        eprintln!("{warning}");
    }
    // mongosh checks FIPS mode before anything else and stops when it cannot
    // be turned on.
    if cli.tls_fips_mode {
        if let Err(details) = tls::check_fips() {
            eprintln!("Could not enable FIPS mode. This mongo-sh installation does not appear to");
            eprintln!("support FIPS. Build mongo-sh with `--features fips` to enable it.");
            eprintln!("Error details:");
            eprintln!("Error: {details}");
            std::process::exit(1);
        }
    }
    if cli.help {
        print!("{}", cli::USAGE);
        return;
    }
    if cli.version {
        println!("{}", env!("CARGO_PKG_VERSION"));
        return;
    }
    if cli.build_info {
        println!("{}", build_info());
        return;
    }

    // Deeply nested documents recurse through the formatter and the BSON
    // converter, so the shell runs on a thread with a generous stack.
    let shell = std::thread::Builder::new()
        .name("mongo-sh".into())
        .stack_size(engine::JS_STACK_SIZE + 16 * 1024 * 1024)
        .spawn(move || run(cli))
        .expect("failed to start the shell thread");
    let code = shell.join().unwrap_or(1);
    std::process::exit(code);
}
