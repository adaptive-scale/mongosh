//! mongo-sh: a MongoDB shell compatible with mongosh, written in Rust.

mod active;
mod bson_bindings;
mod bson_kind;
mod builtins;
mod class_builder;
mod classes;
mod cli;
mod collection;
mod command;
mod connection_string;
mod convert;
mod cursor;
mod database;
mod diagnostics;
mod ejson;
mod encryption;
mod engine;
mod errors;
mod handles;
mod help;
mod http;
mod inspect;
mod js;
mod lexer;
mod locale;
mod mongo;
mod native;
mod node;
mod oidc;
mod pattern;
mod process;
mod repl;
mod replica_set;
mod runtime;
mod runtime_globals;
mod scheduler;
mod session;
mod session_log;
mod settings;
mod sharding;
mod shell;
mod snippets;
mod source;
mod state_file;
mod streams;
mod system_error;
mod terminal_color;
mod tls;
mod updates;
mod warnings;
mod write_batch;

use std::io::{IsTerminal, Write};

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

fn prepare_tls(cli: &cli::Cli) -> Result<(), String> {
    // Resolve process-wide TLS settings before prompting or opening a connection.
    let disabled_protocols = cli
        .tls_disabled_protocols
        .as_deref()
        .map(tls::DisabledProtocols::parse)
        .transpose()
        .map_err(|message| format!("MongoshInvalidInputError: {message}"))?
        .unwrap_or_default();
    let client_cert = cli
        .tls_certificate_selector
        .as_deref()
        .map(tls::resolve_selector)
        .transpose()
        .map_err(|error| error.to_string())?;
    tls::set_process_options(tls::ProcessOptions { disabled_protocols, client_cert, fips: cli.tls_fips_mode });
    Ok(())
}

fn prepare_connection(cli: &cli::Cli) -> Result<Option<connection_string::ConnString>, String> {
    use connection_string::AddressError;

    if cli.nodb {
        return Ok(None);
    }
    let mut connection = cli::build_conn_string(cli).map_err(|error| match error {
        AddressError::Parse(message) => format!("MongoParseError: {message}"),
        AddressError::InvalidInput(message) => format!("MongoshInvalidInputError: [COMMON-10001] {message}"),
    })?;
    let has_username = connection.username.as_ref().is_some_and(|username| !username.is_empty());
    if !has_username && cli.password.as_ref().is_some_and(|password| !password.is_empty()) {
        let hint = if cli.port.is_none() { " (did you mean '--port' instead of '-p'?)" } else { "" };
        return Err(format!("MongoshInvalidInputError: [COMMON-10001] Invalid connection information: Password specified but no username provided{hint}"));
    }

    let prompt_error = |error| format!("Error: could not read password: {error}");
    if cli.password_prompt && has_username || connection.needs_password() {
        connection.password = Some(process::read_password("Enter password: ").map_err(prompt_error)?);
    }
    if tls::key_needs_password(&connection) {
        let password = rpassword::prompt_password("Enter TLS key file password: ").map_err(prompt_error)?;
        connection.set_tls_key_password(&password);
    }
    Ok(Some(connection))
}

/// Everything that must be valid before the shell starts.
fn prepare(
    cli: &cli::Cli,
) -> Result<(Option<connection_string::ConnString>, Option<native::EncryptionOptions>), String> {
    prepare_tls(cli)?;
    // The options for encryption use the process-wide TLS settings.
    Ok((prepare_connection(cli)?, cli.encryption()?))
}

fn run(cli: cli::Cli) -> i32 {
    if let Err(message) = cli.validate() {
        eprintln!("{message}");
        return 1;
    }
    let interactive = cli.launch_mode() == cli::LaunchMode::Interactive;
    let stdout_tty = std::io::stdout().is_terminal();
    let stdin_tty = std::io::stdin().is_terminal();
    let colors = terminal_color::enabled(stdout_tty);
    let (conn, encryption) = match prepare(&cli) {
        Ok(prepared) => prepared,
        Err(message) => {
            eprintln!("{message}");
            return 1;
        }
    };

    let engine = match Engine::new() {
        Ok(engine) => engine,
        Err(message) => {
            eprintln!("mongo-sh: {message}");
            return 1;
        }
    };

    let _driver_scope = native::DriverScope::enter();
    let json = cli.json.is_some();
    let options = settings::StartupOptions {
        interactive,
        colors,
        tty: stdout_tty,
        json: cli.json,
        deep_inspect: cli.deep_inspect,
        skip_startup_warnings: cli.skip_startup_warnings,
        server_api: cli.server_api(),
        encryption,
        oidc: cli.oidc.clone(),
        crypt_shared_path: cli.crypt_shared_path.clone(),
    };
    let setup = engine.context().with(|ctx| -> Result<(), i32> {
        if let Err(error) = settings::setup(&ctx, options) {
            return Err(shell::script::fail(&ctx, js::thrown_value(&ctx, error), false));
        }
        if let Err(error) = session_log::configure(&ctx) {
            return Err(shell::script::fail(&ctx, js::thrown_value(&ctx, error), false));
        }
        if let Some(conn) = &conn {
            if let Err(error) = shell::connect_initial(&ctx, conn.to_uri(), conn.to_redacted()) {
                return Err(shell::script::fail(&ctx, js::thrown_value(&ctx, error), false));
            }
        }
        Ok(())
    });
    if let Err(code) = setup {
        return code;
    }

    let _title = terminal_color::Title::set(stdout_tty);
    let mut code = 0;
    if !interactive && !cli.quiet && (cli.quiet_explicit || cli.verbose) {
        engine.context().with(|ctx| {
            let banner = shell::interactive::banner(&ctx);
            process::write_stdout(format_args!("{banner}\n"));
        });
    }
    if !cli.evals.is_empty() || !cli.files.is_empty() {
        code = engine.context().with(|ctx| shell::script::run(&ctx, &cli.evals, &cli.files, json, conn.is_some()));
    }

    if code == 0 && interactive {
        code = repl::run(&engine, repl::Options { quiet: cli.quiet, norc: cli.norc, stdin_tty });
    }
    if code == 0 {
        code = engine.context().with(|ctx| runtime_globals::exit_code(&ctx));
    }
    engine.context().with(|ctx| {
        if let Err(error) = node::emit_exit(&ctx, code) {
            code = shell::script::fail(&ctx, js::thrown_value(&ctx, error), json);
        }
    });

    session_log::close();
    let _ = std::io::stdout().flush();
    code
}

fn main() {
    let args: Vec<String> = std::env::args_os().skip(1).map(|arg| arg.to_string_lossy().into_owned()).collect();
    let cli = match cli::parse(&args) {
        Ok(cli) => cli,
        Err(cli::ParseError::Usage(message)) => {
            // Same shape as mongosh: the problem, then the usage text.
            eprint!("MongoshUnimplementedError: [COMMON-10001]   {message}\n        {}", cli::USAGE);
            std::process::exit(1);
        }
        Err(cli::ParseError::Invalid(message)) => {
            eprintln!("MongoshUnimplementedError: [COMMON-10001] {message}");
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
        process::write_stdout(format_args!("{}", cli::USAGE));
        return;
    }
    if cli.version {
        process::write_stdout(format_args!("{}\n", env!("CARGO_PKG_VERSION")));
        return;
    }
    if cli.build_info {
        process::write_stdout(format_args!("{}\n", build_info()));
        return;
    }

    // Deeply nested documents recurse through the formatter and the BSON
    // converter, so the shell runs on a thread with a generous stack.
    let shell = std::thread::Builder::new()
        .name("mongo-sh".into())
        .stack_size(64 * 1024 * 1024)
        .spawn(move || run(cli))
        .expect("failed to start the shell thread");
    let code = shell.join().unwrap_or(1);
    std::process::exit(code);
}
