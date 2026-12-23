//! The overview that `help` prints.

use rquickjs::{Array, Ctx, Function, Object, Result};

use crate::{
    help::{self, MANUAL},
    js::object,
};

const PRINT_HELP: &str = "Prints the contents of an object to the output";
const CONNECT_HELP: &str = "Create a new connection and return the Database object. Usage: connect(URI, username [optional], password [optional])";

const SHOW_HELP: &str = "\
'show databases'/'show dbs': Print a list of all available databases
'show collections'/'show tables': Print a list of all collections for current database
'show profile': Prints system.profile information
'show users': Print a list of all users for current database
'show roles': Print a list of all roles for current database
'show log <name>': Display log for current connection, if name is not set uses 'global'
'show logs': Print all logger names.";

const ENTRIES: &[(&str, &str)] = &[    ("use", "Set current database"),
    ("show", SHOW_HELP),
    ("exit", "Quit the MongoDB shell with exit/exit()/.exit"),
    ("quit", "Quit the MongoDB shell with quit/quit()"),
    ("Mongo", "Create a new connection and return the Mongo object. Usage: new Mongo(URI, options [optional])"),
    ("connect", CONNECT_HELP),
    ("it", "result of the last line evaluated; use to further iterate"),
    ("version", "Shell version"),
    ("load", "Loads and runs a JavaScript file into the current shell environment"),
    ("passwordPrompt", "Prompts the user for a password"),
    ("sleep", "Sleep for the specified number of milliseconds"),
    ("print", PRINT_HELP),
    ("printjson", "Alias for print()"),
    ("convertShardKeyToHashed", "Returns the hashed value for the input using the same hashing function as a hashed index."),
    ("cls", "Clears the screen like console.clear()"),
    ("isInteractive", "Returns whether the shell will enter or has entered interactive mode"),
    ("config", "'config.get(<key>)'/'config.set(<key>, <value>)': Read or change shell settings such as displayBatchSize and inspectDepth"),
];

/// The `help` global.
pub(super) fn help<'js>(ctx: &Ctx<'js>) -> Result<Function<'js>> {
    let entries = Array::new(ctx.clone())?;
    for (index, (name, description)) in ENTRIES.iter().enumerate() {
        entries.set(index, object!(ctx; "name" => *name, "description" => *description))?;
    }
    help::help_with_metadata(object!(ctx; "help" => "Shell Help", "docs" => MANUAL, "attr" => entries))
}

/// Document the commands that have help of their own.
pub(super) fn attach<'js>(commands: &Object<'js>) -> Result<()> {
    help::attach_help(&commands.get("print")?, "print({ some: \"value\" })", None, Some(PRINT_HELP))?;
    help::attach_help(&commands.get("connect")?, "", Some(&format!("{MANUAL}/connect")), Some(CONNECT_HELP))
}
