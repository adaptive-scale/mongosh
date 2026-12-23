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
mod startup;
mod state_file;
mod streams;
mod system_error;
mod terminal_color;
mod tls;
mod updates;
mod warnings;
mod write_batch;

fn main() {
    std::process::exit(startup::main());
}
