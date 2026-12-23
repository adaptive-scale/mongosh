//! What happens between the command line and the prompt or the scripts.

use std::{
    io::{IsTerminal, Write},
    thread,
};

use rquickjs::Ctx;

use crate::{
    cli::{self, Cli, LaunchMode, ParseError},
    connection_string::{AddressError, ConnString},
    engine::Engine,
    js::thrown_value,
    native::{DriverScope, EncryptionOptions},
    node, process, repl, runtime_globals, session_log,
    settings::{self, StartupOptions},
    shell::{self, script},
    terminal_color, tls,
};

/// Deeply nested documents recurse through the formatter and the BSON converter.
const STACK_SIZE: usize = 64 * 1024 * 1024;

/// Run the program and return its exit code.
pub(crate) fn main() -> i32 {
    let args: Vec<String> = std::env::args_os().skip(1).map(|arg| arg.to_string_lossy().into_owned()).collect();
    let cli = match cli::parse(&args) {
        Ok(cli) => cli,
        Err(ParseError::Usage(message)) => {
            // Same shape as mongosh: the problem, then the usage text.
            eprint!("MongoshUnimplementedError: [COMMON-10001]   {message}\n        {}", cli::USAGE);
            return 1;
        }
        Err(ParseError::Invalid(message)) => {
            return fail(format_args!("MongoshUnimplementedError: [COMMON-10001] {message}"))
        }
    };
    for warning in &cli.warnings {
        eprintln!("{warning}");
    }
    // mongosh checks FIPS mode before anything else and stops when it cannot be turned on.
    if cli.tls_fips_mode {
        if let Err(details) = tls::check_fips() {
            return fail(format_args!(
                "Could not enable FIPS mode. This mongo-sh installation does not appear to\n\
                 support FIPS. Build mongo-sh with `--features fips` to enable it.\n\
                 Error details:\n\
                 Error: {details}"
            ));
        }
    }
    if cli.help {
        process::write_stdout(format_args!("{}", cli::USAGE));
        return 0;
    }
    if cli.version {
        process::write_stdout(format_args!("{}\n", env!("CARGO_PKG_VERSION")));
        return 0;
    }
    if cli.build_info {
        process::write_stdout(format_args!("{}\n", build_info()));
        return 0;
    }

    let shell = thread::Builder::new()
        .name("mongo-sh".into())
        .stack_size(STACK_SIZE)
        .spawn(move || run(&cli).unwrap_or_else(|code| code))
        .expect("failed to start the shell thread");
    shell.join().unwrap_or(1)
}

fn fail(message: impl std::fmt::Display) -> i32 {
    eprintln!("{message}");
    1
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

fn prepare_tls(cli: &Cli) -> Result<(), String> {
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

fn prepare_connection(cli: &Cli) -> Result<Option<ConnString>, String> {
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
fn prepare(cli: &Cli) -> Result<(Option<ConnString>, Option<EncryptionOptions>), String> {
    prepare_tls(cli)?;
    // The options for encryption use the process-wide TLS settings.
    Ok((prepare_connection(cli)?, cli.encryption()?))
}

/// Run the shell. An error is the exit code for a problem that was already reported.
fn run(cli: &Cli) -> Result<i32, i32> {
    cli.validate().map_err(fail)?;
    let (connection, encryption) = prepare(cli).map_err(fail)?;
    let engine = Engine::new().map_err(|message| fail(format_args!("mongo-sh: {message}")))?;
    let _driver_scope = DriverScope::enter();

    let interactive = cli.launch_mode() == LaunchMode::Interactive;
    let stdout_tty = std::io::stdout().is_terminal();
    let options = StartupOptions {
        interactive,
        colors: terminal_color::enabled(stdout_tty),
        tty: stdout_tty,
        json: cli.json,
        deep_inspect: cli.deep_inspect,
        skip_startup_warnings: cli.skip_startup_warnings,
        server_api: cli.server_api(),
        encryption,
        oidc: cli.oidc.clone(),
        crypt_shared_path: cli.crypt_shared_path.clone(),
    };
    engine.context().with(|ctx| {
        set_up(&ctx, options, connection.as_ref()).map_err(|error| script::fail(&ctx, thrown_value(&ctx, error), false))
    })?;

    let _title = terminal_color::Title::set(stdout_tty);
    let mut code = engine.context().with(|ctx| run_scripts(&ctx, cli, connection.is_some()));
    if code == 0 && interactive {
        let stdin_tty = std::io::stdin().is_terminal();
        code = repl::run(&engine, repl::Options { quiet: cli.quiet, norc: cli.norc, stdin_tty });
    }
    engine.context().with(|ctx| {
        if code == 0 {
            code = runtime_globals::exit_code(&ctx);
        }
        if let Err(error) = node::emit_exit(&ctx, code) {
            code = script::fail(&ctx, thrown_value(&ctx, error), cli.json.is_some());
        }
    });

    session_log::close();
    let _ = std::io::stdout().flush();
    Ok(code)
}

fn set_up(ctx: &Ctx<'_>, options: StartupOptions, connection: Option<&ConnString>) -> rquickjs::Result<()> {
    settings::setup(ctx, options)?;
    session_log::configure(ctx)?;
    match connection {
        Some(connection) => shell::commands::connect_initial(ctx, connection),
        None => Ok(()),
    }
}

/// Run what `--eval` and the file names give, and return the exit code.
fn run_scripts(ctx: &Ctx<'_>, cli: &Cli, connected: bool) -> i32 {
    let batch = cli.launch_mode() == LaunchMode::Batch;
    if batch && !cli.quiet && (cli.quiet_explicit || cli.verbose) {
        process::write_stdout(format_args!("{}\n", shell::banner::banner(ctx)));
    }
    if cli.evals.is_empty() && cli.files.is_empty() {
        return 0;
    }
    script::run(ctx, &cli.evals, &cli.files, cli.json.is_some(), connected)
}
