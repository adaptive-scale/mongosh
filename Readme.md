<p align="center">
  <img src="assets/logo.svg" alt="mongo-sh" width="800"/>
</p>

`mongo-sh` is a MongoDB shell that behaves like [`mongosh`](https://www.mongodb.com/docs/mongodb-shell/), written in Rust. It has the same commands, result shapes and output formatting, in a single self-contained binary with no Node.js runtime.

```
$ mongo-sh "mongodb://localhost:27017" -u admin -p
╭─────────────────────────────────────────────────────╮
│  mongo-sh 2.1.0  ·  MongoDB shell, written in Rust  │
╰─────────────────────────────────────────────────────╯

  Connecting to:   mongodb://<credentials>@localhost:27017/?directConnection=true&serverSelectionTimeoutMS=2000&appName=mongo-sh+2.1.0
  Using MongoDB:   8.0.4  (replica set rs0, primary)
  Using mongo-sh:  2.1.0
  Database:        test

  Type help for commands, show dbs to list databases, exit to quit.

rs0 [direct: primary] test> db.users.find({ age: { $gte: 25 } }).sort({ name: 1 })
[
  { _id: ObjectId('65a1f0c2e4b0a1b2c3d4e5f6'), name: 'Alice', age: 30 },
  { _id: ObjectId('65a1f0c2e4b0a1b2c3d4e5f7'), name: 'Bob', age: 41 }
]
```

## Performance

Median times on our Linux x86-64 development server, against MongoDB 8.0.32:

| | mongo-sh | mongosh 2.14.4 |
|---|---|---|
| Start the shell | 22 ms | 2,457 ms |
| Connect, authenticate and ping | 54 ms | 4,276 ms |
| Peak memory at startup | 14 MiB | 260 MiB |

Each figure is the median of 15 runs. The two shells were measured a day apart on a shared, busy machine, so read them as a rough comparison.

## Compatibility with mongosh

The [parity suite](tests/parity) replays snippets, command lines and interactive sessions, and compares stdout, stderr and exit codes with output recorded from the real mongosh (2.12.0 and 2.14.4). Values that change between runs, such as generated IDs, are normalized first.

Results of the default suite at commit `b1276f6`, against MongoDB 8.0.32:

| Result | Snippets |
|---|---|
| Identical output | 2,056 of 2,276 |
| Documented differences, each with its reason in [`known-differences.txt`](tests/parity/known-differences.txt) | 220 |
| Open mismatches | 0 |

A further 38 snippets need a sharded cluster, a secondary, a standalone server or failpoints. They all match too.

mongo-sh works with MongoDB 3.6 and later. The [compatibility check](tests/compatibility/legacy.sh) runs against authenticated replica sets on 3.6, 4.0, 4.2, 4.4 and 8.0, and the Alpine image was also tested with 5.0, 6.0, 7.0 and 8.2.

### What is covered

- **Output formatting** — line breaking, array columns, quoting and colours as in mongosh, BSON type rendering, and cursors with `Type "it" for more`.
- **Collections** — reads, writes, `bulkWrite` and the legacy `Bulk` API, `aggregate`, `explain()`, `watch()`, index management, Atlas Search indexes, plan cache, map-reduce, `stats` and `validate`. Options such as `readConcern`, `timeoutMS` and `promoteValues` are read the way the Node driver reads them.
- **Cursors** — every chaining method (`sort`, `limit`, `hint`, `collation`, `readPref`, `tailable`, …), `map`, `forEach`, `toArray`, `next`, `tryNext`, `hasNext` and `explain`.
- **Databases** — `runCommand`/`adminCommand`, `aggregate`, user and role management, `auth`/`logout`, `createCollection`/`createView`, `currentOp`/`killOp`, profiling, log levels, `stats`, `serverStatus`, `watch`.
- **Connections and sessions** — `Mongo`, `connect()`, read preference / read concern / write concern, `startSession()`, multi-document transactions, `withTransaction`.
- **Replica sets and sharding** — the `rs` and `sh` helpers.
- **Atlas Stream Processing** — the `sp` global.
- **BSON types** — `ObjectId`, `Long`/`NumberLong`, `Int32`/`NumberInt`, `Double`, `Decimal128`/`NumberDecimal`, `Timestamp`, `Binary`/`BinData`/`HexData`/`MD5`, `UUID` and the legacy UUID encodings, `MinKey`, `MaxKey`, `BSONRegExp`, `BSONSymbol`, `Code`, `DBRef`, `ISODate`, plus `EJSON` and `bsonsize`.
- **Shell** — `use`, `show dbs|collections|users|roles|profile|logs|log`, `it`, `help`, `load()`, `print`/`printjson`, `config`, `edit`, `snippet`, `--eval`, script files, `--json`, `--shell`, `--nodb`, `~/.mongoshrc.js`, command history, tab completion, multi-line input, Ctrl-C to interrupt a running operation.
- **Errors** — the same error classes, codes and messages (`MongoServerError`, `MongoBulkWriteError`, `MongoshInvalidInputError: [COMMON-10001] …`), on stderr with exit code 1 in scripts.

### Node.js modules

Scripts can use `require()` and `import()` with local files, npm packages in `node_modules`, and these Node.js modules: `assert`, `async_hooks`, `buffer`, `child_process`, `crypto`, `diagnostics_channel`, `events`, `fs`, `module`, `os`, `path`, `perf_hooks`, `process`, `punycode`, `querystring`, `readline`, `stream`, `string_decoder`, `timers`, `tty`, `url`, `util` and `zlib`. As in mongosh, they are also global variables, next to `Buffer`, `URL`, `TextEncoder`, `structuredClone` and the other usual globals.

```js
const { groupBy } = require("lodash");
fs.writeFileSync("users.json", JSON.stringify(db.users.find().toArray()));
```

These modules are Node.js 24's own library files, on top of a native layer written in Rust. They load when a script first uses them, so they do not slow down the start of the shell. The differences from mongosh:

- Modules can see the globals of the shell, such as `db` and `print`. mongosh hides them.
- `import()` also works in scripts and `--eval`. mongosh supports it only at the prompt.
- A script or `--eval` ends when its timers, callbacks and child processes have finished. mongosh stops them at the end of the script, unless the last value is a promise that waits for them.
- An imported CommonJS file runs just before the ES module that imports it, instead of in the order of the imports.
- `async_hooks.createHook()` does not see promises, or the timers and callbacks of the shell. `AsyncLocalStorage` follows all of them.
- `perf_hooks` does not report garbage collection.

These parts of Node.js are not available. A module or `crypto` function that is missing throws an error that names it, so a package that loads such a module at the start does not work. The case [`node_missing`](tests/parity/cases/node_missing.js) has one test for each part.

| Area | Not available |
| --- | --- |
| Networking | `http`, `https`, `http2`, `net`, `tls`, `dgram`, `dns`, `fetch` and its classes, `WebSocket` |
| Threads and processes | `worker_threads`, `cluster`, `MessageChannel`, `BroadcastChannel`, `child_process.fork()`, more than the three standard streams for a child process |
| Cryptography | Ciphers, signatures, key pairs, key exchange, prime numbers, certificates, Argon2, SHAKE and BLAKE2 hashes, and Web Crypto except `getRandomValues()` and `randomUUID()`. With `--tlsFIPSMode`, all of `crypto` |
| Files | `fs.watch()`, `fs.watchFile()` |
| Web APIs | `Blob`, `File`, web streams, `URLPattern`, `navigator`, `WebAssembly` |
| Measurements | Histograms with moving averages, sliding windows or statistical tests, and their export and import |
| Runtime | `vm`, `v8`, `inspector`, `repl`, `domain`, `wasi`, `console` as a module, `node:sqlite`, `node:test`, `node:sea` |
| Loading code | Native addons, TypeScript files, `module.register()` and the other loader hooks |
| `process` | `report`, `finalization`, `execve()`, `dlopen()`, changing the user or group, `threadCpuUsage()` |

### Where it differs

mongo-sh embeds the [QuickJS](https://github.com/quickjs-ng/quickjs) engine and the official MongoDB Rust driver instead of Node.js and the Node driver. Most differences come from that:

- **Node.js APIs for scripting only.** [Node.js modules](#nodejs-modules) lists what works and what is missing.
- **Automatic encryption needs a file from MongoDB.** mongosh includes MongoDB's `crypt_shared` library, whose licence does not allow that here. See [Field level encryption](#field-level-encryption).
- **Not included:** telemetry.
- **`--kmsURL` is honored.** It is the endpoint of the AWS key service for new data keys that do not name one. mongosh accepts the option and ignores it.
- **`NO_PROXY` applies to database connections.** mongosh connects through the proxy of the environment even to the hosts in this list.
- **Log files:** each session writes a structured log to `~/.mongodb/mongo-sh/<id>_log`, as mongosh does. It has the commands you enter and the shell methods that they call, except those that can hold a password. `log.getPath()` shows the file, and `config.set("disableLogging", true)` turns logging off. The arguments are as you wrote them: mongosh also lists default values, and some methods that the shell calls itself.
- **JavaScript error wording.** QuickJS reports syntax errors with different text and positions. The most common runtime errors (`x is not a function`, `Cannot read properties of undefined`) are displayed in the Node.js wording, but `error.message` carries the engine's own.
- **No async rewriter.** mongosh rewrites scripts to await shell calls implicitly. mongo-sh runs those calls synchronously, so they also work in places where mongosh rejects them or returns a promise, such as generators, class fields and `sort` callbacks.
- **`--tlsDisabledProtocols` is honored.** mongosh accepts the option and ignores it.
- **Help text** has the same layout as mongosh's, with descriptions written for this project.
- **Small extras:** top-level `await` works in `--eval` and scripts, and `tojson()` / `tojsononeline()` from the legacy `mongo` shell are kept.

## Installation

> [!NOTE]
> Version 2 has not been released yet. The latest [release](https://github.com/adaptive-scale/mongosh/releases) is 1.1.0, the older Go shell, whose archives have different names. Until 2.1.0 is published, build from source; the install script and download links below will not work.

### From source

Requires Rust 1.99 or later and a C compiler, because QuickJS and MongoDB's C libraries are compiled from source.

```bash
git clone https://github.com/adaptive-scale/mongosh.git
cd mongosh
make build        # target/release/mongo-sh
make install      # into ~/.cargo/bin
```

### Install script (Linux, macOS)

```bash
curl -fsSL https://raw.githubusercontent.com/adaptive-scale/mongosh/master/install.sh | sh
```

The script downloads the archive for your OS and CPU, checks it against the release's SHA-256 checksums and installs the binary to `/usr/local/bin`, or `~/.local/bin` if that is not writable. Set `MONGO_SH_VERSION=v2.1.0` to choose a version and `MONGO_SH_INSTALL_DIR` to choose a directory:

```bash
curl -fsSL https://raw.githubusercontent.com/adaptive-scale/mongosh/master/install.sh | MONGO_SH_INSTALL_DIR="$HOME/bin" sh
```

### Manual download

Each release has one archive per platform on the [releases page](https://github.com/adaptive-scale/mongosh/releases):

| Platform | Archive |
|---|---|
| Linux x86-64 / ARM64 (static, any distribution) | `mongo-sh-linux-amd64.tar.gz` / `mongo-sh-linux-arm64.tar.gz` |
| macOS Intel / Apple Silicon | `mongo-sh-darwin-amd64.tar.gz` / `mongo-sh-darwin-arm64.tar.gz` |
| Windows x86-64 / ARM64 | `mongo-sh-windows-amd64.zip` / `mongo-sh-windows-arm64.zip` |

### Container image

```bash
docker build -t mongo-sh .
docker run --rm -it mongo-sh "mongodb://host.docker.internal:27017"
```

The default image holds only the static binary, on distroless. `docker build --target alpine -t mongo-sh:alpine .` builds an Alpine image with `sh`, `openssl`, Kerberos support and a `mongosh` link to the binary.

## Usage

The command line is mongosh's:

```bash
# Connect to localhost:27017 (default)
mongo-sh

# Connect with a URI, a host/port, or just a database name
mongo-sh "mongodb+srv://cluster0.example.mongodb.net/mydb"
mongo-sh --host myhost --port 27018
mongo-sh mydb

# Authenticate (-p without a value prompts for the password)
mongo-sh -u admin -p
mongo-sh -u admin -p secret --authenticationDatabase admin

# Evaluate and exit; only the result of the last --eval is printed
mongo-sh --quiet --eval 'db.orders.countDocuments({ status: "open" })'

# Machine-readable output
mongo-sh --quiet --json=relaxed --eval 'db.orders.findOne()'

# Run script files, then optionally stay in the shell
mongo-sh migrate.js seed.js
mongo-sh --shell setup.js

# No connection: just the JavaScript shell and BSON types
mongo-sh --nodb
```

Run `mongo-sh --help` for every option.

Settings and command history are stored in `~/.mongodb/mongo-sh`. `~/.mongoshrc.js` runs at startup unless you pass `--norc`.

### Settings for all users

An administrator can set the defaults for everyone on a machine in a YAML file. It is the file that mongosh reads, so both shells use the same settings. What a user sets with `config.set()` comes first.

| System | File |
|---|---|
| Linux | `/etc/mongosh.conf` |
| macOS | `/usr/local/etc/mongosh.conf`, `/opt/homebrew/etc/mongosh.conf` or `/etc/mongosh.conf` |
| Windows | `mongosh.cfg` next to the program |

```yaml
mongosh:
  displayBatchSize: 50
  disableLogging: true
```

### New versions

At the prompt, the shell asks GitHub at most once a day whether there is a newer release, and mentions it the next time it starts. The request contains nothing about you or your databases. `config.set("updateURL", "")` turns this off. The shell does not ask in containers, in CI, with `--quiet` or in scripts.

### Snippets

`snippet install <name>` adds one of [mongosh's snippets](https://github.com/mongodb-labs/mongosh-snippets), which are scripts that load when the shell starts. `snippet search` lists them, and `snippet help` explains the other commands. This needs `npm` 6 or later in your `PATH`. The snippets are not part of mongo-sh, so look at what you install.

### Proxies

To reach the server through a SOCKS5 proxy, put `proxyHost`, `proxyPort`, `proxyUsername` and `proxyPassword` in the connection string, or set `MONGODB_PROXY` or `ALL_PROXY` to an address such as `socks5://user:password@proxy:1080`. Hosts in `NO_PROXY` are reached directly. HTTP proxies are not supported for database connections.

## Authentication

SCRAM (user name and password), X.509, AWS IAM and OpenID Connect are supported in every default build. Kerberos is a build option. For X.509, pass a client certificate as described under [TLS](#tls).

### AWS IAM

Set `authMechanism=MONGODB-AWS&authSource=%24external` in the connection string. Credentials come from the AWS SDK credential chain: the workload's environment or a shared credentials profile.

To pass temporary credentials explicitly, put the access key and secret in the URI userinfo, and the session token in `--awsIamSessionToken` or as `AWS_SESSION_TOKEN` in `authMechanismProperties`. Builds with `--no-default-features` leave out AWS IAM.

### OpenID Connect

`--authenticationMechanism MONGODB-OIDC` opens your browser to sign in with the identity provider of the server, as mongosh does. The tokens stay in memory: every connection of the session shares them, and the shell refreshes them when the provider allows that.

| Option | Setting | Notes |
|---|---|---|
| `--oidcFlows` | | `auth-code` (the default) uses the browser of this machine. `device-auth` shows an address and a code for a browser on any device, such as when you work over SSH. With `auth-code,device-auth`, the second is used when the browser does not open. |
| `--browser` | `browser` | Command that opens the browser, or `false` for none. |
| `--oidcRedirectUri` | `oidcRedirectURI` | Where the provider sends the browser after you sign in. The shell listens there. Default: `http://localhost:27097/redirect`. |
| `--oidcTrustedEndpoint` | `oidcTrustedEndpoints` | Without this, only MongoDB Atlas and servers on your own machine get your token. The option trusts the servers of the connection string; the setting has a list of host names. |
| `--oidcIdTokenAsAccessToken` | | For providers whose access tokens are not JSON Web Tokens. |
| `--oidcNoNonce` | | For providers that do not support a nonce. |
| `--oidcDumpTokens` | | Prints the claims of the tokens, to find configuration problems. `=include-secrets` prints the tokens too. |

The certificate of the provider must chain to a certificate that the operating system trusts, to a Mozilla root CA or to `--tlsCAFile`. Workloads on Azure, Google Cloud and Kubernetes can use `authMechanismProperties=ENVIRONMENT:azure`, `gcp` or `k8s` instead of a browser.

### Kerberos

Kerberos needs a build with the `kerberos` feature; the Alpine image includes it. To build it locally, install Clang and your platform's GSSAPI development package, then run `make vendor` and `cargo build --release --locked --features kerberos`.

On Unix, get a ticket with `kinit` or point `KRB5CCNAME` at a credential cache. Put the principal in the URI userinfo, set `authMechanism=GSSAPI&authSource=%24external`, and connect using the host name in the server's service principal. If the service name is not `mongodb`, set `SERVICE_NAME` in `authMechanismProperties` or pass `--gssapiServiceName`. `--sspiHostnameCanonicalization` and `--sspiRealmOverride` are for Windows.

## TLS

mongosh's TLS options work on the command line and, where mongosh allows it, in the connection string:

| Option | Notes |
|---|---|
| `--tls` | `mongodb+srv://` turns TLS on by itself. |
| `--tlsCAFile` | Only this file is trusted then. Without it, the server certificate must chain to a certificate that the operating system trusts, or to a Mozilla root CA (built into the binary). `SSL_CERT_FILE` and `SSL_CERT_DIR` replace the certificates of the operating system. |
| `--tlsCertificateKeyFile` | Certificate chain and key in one PEM file. PKCS#8, PKCS#1 (`RSA PRIVATE KEY`) and SEC1 (`EC PRIVATE KEY`) keys. Also used for X.509 authentication. |
| `--tlsCertificateKeyFilePassword` | For encrypted keys: PKCS#8 (`ENCRYPTED PRIVATE KEY`) or OpenSSL's traditional format (AES or 3DES `DEK-Info`). Asked for when the key is encrypted and no password is given. Hidden in the connection string the shell prints. |
| `--tlsAllowInvalidHostnames` | The certificate is still checked, except for the host name. |
| `--tlsAllowInvalidCertificates` | No check of the server certificate. `tlsInsecure=true` in the connection string does the same. |
| `--tlsCRLFile` | PEM or DER revocation lists. As with OpenSSL, every certificate in the chain needs a current CRL from its issuer, and an expired CRL fails the connection. |
| `--tlsDisabledProtocols` | Comma-separated `TLS1_0`, `TLS1_1`, `TLS1_2`, `TLS1_3`. mongo-sh speaks TLS 1.2 and 1.3 only, so `TLS1_0` and `TLS1_1` are always off. |
| `--tlsCertificateSelector` | `subject=<name>` or `thumbprint=<hex>`. macOS: an identity from the keychain search list, subject matched exactly against the certificate's summary, thumbprint as SHA-1 or SHA-256. Windows: the "My" store of the local machine, then of the current user (subject as a substring, as Windows matches it). The private key stays in the keychain or key provider and is used to sign in place, so non-exportable keys work. Not available on Linux, as in mongosh. |
| `--tlsFIPSMode` | Needs a build with the `fips` feature (below); other builds stop at startup, as mongosh does when its TLS library has no FIPS support. |

The deprecated `--ssl*` spellings of these options are accepted with mongosh's deprecation warning.

**FIPS builds.** After `make vendor`, `cargo build --release --features fips` uses the FIPS-validated aws-lc module for TLS and field level encryption. Building it needs CMake, Go and a C compiler, so the release archives are built without it. FIPS mode covers the TLS connections and field level encryption. SCRAM password hashing is done by the driver's own code, and the Node.js module `crypto` is not available in this mode.

TLS uses [rustls](https://github.com/rustls/rustls), configured in [`src/tls`](src/tls).

## Field level encryption

Client-side field level encryption and queryable encryption work as in mongosh: pass the options to `Mongo()`, or the options for the key vault and AWS on the command line.

```javascript
const encrypted = Mongo("mongodb://localhost", {
  keyVaultNamespace: "encryption.keys",
  kmsProviders: { local: { key: BinData(0, "<96 random bytes>") } },
})
encrypted.getKeyVault().createKey("local", ["personal"])
encrypted.getClientEncryption().encrypt(UUID("..."), "secret", "AEAD_AES_256_CBC_HMAC_SHA_512-Random")
encrypted.getDB("app").createEncryptedCollection("people", { provider: "local", createCollectionOptions: { ... } })
```

- **Explicit encryption** with `getClientEncryption()`, and reading encrypted documents, need nothing else. Pass `explicitEncryptionOnly: true` or `bypassQueryAnalysis: true` to use it on MongoDB Community.
- **Automatic encryption** needs MongoDB Enterprise or Atlas, as in mongosh. It also needs a component from MongoDB that reads your queries: either the [`crypt_shared` library](https://www.mongodb.com/docs/manual/core/queryable-encryption/install-library/), named with `--cryptSharedLibPath`, or `mongocryptd` in your `PATH`. The static Linux binaries cannot load a library, so they need `mongocryptd`.
- A FIPS build uses the FIPS-validated aws-lc module for encryption too, so encryption works with `--tlsFIPSMode`.

## Shell examples

```javascript
// Switch database, list collections
use mydb
show collections

// Insert
db.users.insertOne({ name: "Alice", age: 30 })
db.users.insertMany([{ name: "Bob" }, { name: "Charlie" }])

// Query
db.users.find({ age: { $gte: 25 } }).sort({ name: 1 }).limit(10)
db.users.findOne({ name: "Alice" })

// Update and delete
db.users.updateOne({ name: "Alice" }, { $set: { age: 31 } })
db.users.deleteMany({ status: "inactive" })

// Aggregation
db.orders.aggregate([
  { $match: { status: "completed" } },
  { $group: { _id: "$customerId", total: { $sum: "$amount" } } },
  { $sort: { total: -1 } }
])

// Indexes and query plans
db.users.createIndex({ email: 1 }, { unique: true })
db.users.find({ age: { $gt: 25 } }).explain("executionStats")

// Transactions
const session = db.getMongo().startSession()
session.withTransaction(() => {
  const accounts = session.getDatabase("bank").accounts
  accounts.updateOne({ _id: "a" }, { $inc: { balance: -100 } })
  accounts.updateOne({ _id: "b" }, { $inc: { balance: 100 } })
})

// Administration
db.serverStatus()
db.currentOp()
rs.status()
sh.status()
```

## Development

```bash
make build                          # release build for this machine
make verify                         # every check below, on servers of its own in Docker
make test                           # unit tests
make lint                           # formatting and Clippy
make vendor                         # download and patch the libraries in vendor/
make vendor-check                   # vendor/ matches the patches
make parity                         # compare with recorded mongosh output (see below)
bash tests/tls/run.sh               # every TLS option against TLS servers in Docker
bash tests/srv/run.sh               # mongodb+srv connections, with a local DNS server
bash tests/compatibility/legacy.sh  # older MongoDB versions in Docker
```

`make verify` builds the shell and runs the suites at the same time, each with its own disposable servers. It prints one line per suite and writes the logs to `target/verify`. `make verify SUITES="tls srv"` runs only those; `python3 tests/verify.py --help` lists them. `make verify SUITES=enterprise` checks automatic encryption, and `SUITES=oidc` checks OpenID Connect. They only run when you name them, because they download the image of MongoDB Enterprise, whose licence limits it to evaluation and development. Set `VERIFY_BIND` to publish the servers on another host address than 127.0.0.1.

mongo-sh is built with a patched MongoDB driver, rustyline and QuickJS, with files from the Node.js library, and with MongoDB's C libraries libmongocrypt and libbson and Intel's decimal library, which need a C compiler. The repository has only the patches. `make` downloads the published versions, checks their checksums and writes the patched sources to `vendor/`, which needs Python 3, Git and, the first time, a network connection. Run `make vendor` once before you use `cargo` directly, and again when the patches change. To change a library, edit it in `vendor/` and run `python3 scripts/vendor.py --refresh <library>`.

`rust-toolchain.toml` pins the compiler that development builds use.

Set `MONGO_COMPAT_CLIENT_IMAGE` to run the compatibility check with a built image, and pass server images as arguments to choose the versions.

### Parity suite

`tests/parity/cases` holds the snippets and `tests/parity/expected` holds what mongosh printed for each one.

```bash
make parity-server                                # MongoDB 8.0 and mongosh in Docker (single-node replica set)
make parity                                       # run the default suite
bash tests/parity/parity.sh --show collection:12  # one snippet with both outputs
PARITY_REFERENCE=/path/to/mongosh-2.14.4 bash tests/parity/parity.sh --record my_case  # record a new case
make parity-server-stop
```

Cases for other deployments are grouped in lanes: `make parity-server PARITY_DEPLOYMENT=sharded` starts such a server, and `PARITY_LANE=sharded` selects its cases. The other lanes are `secondary`, `standalone` and `failpoint`. The header of [`parity.sh`](tests/parity/parity.sh) lists every option, and [`COVERAGE.md`](tests/parity/COVERAGE.md) describes the cases and the terminal tests.

### Releases

`make release` cross-compiles all six platforms in Docker with [cargo-zigbuild](https://github.com/rust-cross/cargo-zigbuild) and writes the archives and `checksums.txt` to `dist/`. Limit it with `PLATFORMS="linux/amd64 darwin/arm64"`. `make gh-release` publishes `dist/` as a GitHub release (requires `gh`).

### Architecture

QuickJS evaluates user JavaScript. Everything else, from the CLI to the shell APIs and result formatting, is implemented in Rust and registered in the QuickJS context.

```
src/
  main.rs               entry point
  startup.rs            from the command line to the prompt or the scripts
  cli.rs                command-line options
  connection_string.rs  connection strings and their redacted form
  engine.rs             QuickJS setup and the shell's bindings
  builtins.rs           QuickJS builtins adjusted to behave as in Node
  runtime_globals.rs    process, queueMicrotask and AbortSignal
  js.rs                 helpers for QuickJS values and per-context state
  classes.rs            the shell's JavaScript classes
  class_builder.rs      defines a class together with its help
  lexer.rs              source preparation, multi-line input
  repl.rs               read-eval-print loop, input and history
  shell.rs              shell commands, script evaluation, tab completion
  handles.rs            connection, database, collection and session objects and their state
  active.rs             the current database, cursor and caches
  settings.rs           startup options and the saved configuration
  state_file.rs         atomic writes of the shell's own files
  scheduler.rs          jobs, timers and promise rejections
  runtime.rs            the async runtime and Ctrl-C
  process.rs            terminal output, files and exit
  system_error.rs       errors of the operating system, as Node.js reports them
  terminal_color.rs     colour support and input styling
  native.rs             driver commands, cursors, sessions, timeouts and errors
  command.rs            command routing and operation options
  mongo.rs              connections
  database.rs           database methods
  collection.rs         collection methods, indexes and bulk writes
  write_batch.rs        limits and checks shared by the write helpers
  cursor.rs             query, aggregation and change stream cursors
  session.rs            sessions and transactions
  replica_set.rs        the rs helpers
  sharding.rs           the sh helpers
  bson_bindings.rs      BSON types exposed to scripts
  bson_kind.rs          names of the BSON types
  convert.rs            JavaScript and BSON conversion
  ejson.rs              Extended JSON
  inspect.rs            value formatting
  locale.rs             locale-aware formatting (Intl)
  help.rs               help texts
  errors.rs             error classes and argument checks
  diagnostics.rs        error messages and stack traces
  source.rs             evaluated sources that error locations refer to
  warnings.rs           warnings printed once per session
  pattern.rs            regular expressions compiled on first use
  encryption.rs         field level encryption: options, keys and encrypted collections
  oidc.rs               signing in with OpenID Connect
  session_log.rs        the log file of a session
  snippets.rs           the snippet command
  streams.rs            the sp global
  updates.rs            the notice about new versions
  http.rs               requests to other servers than MongoDB's
  tls.rs                TLS configuration, certificate stores
  node/                 Node.js modules
    loader.rs, esm.rs   require() and import()
    globals.rs          the globals that Node.js adds
    process.rs          the process object
    binding/            the native functions behind internalBinding()
    js/                 the scripts of this layer, one for each binding
build.rs                compiles the scripts of src/node to bytecode
vendor/                 versions of and patches for the MongoDB driver, rustyline, QuickJS, the Node.js library and libmongocrypt
tests/                  parity, TLS and compatibility tests
```

The patches are listed in the `MONGO_SH_PATCHES.md` of [the driver](vendor/mongodb-patches/MONGO_SH_PATCHES.md), [rustyline](vendor/rustyline-patches/MONGO_SH_PATCHES.md), [QuickJS](vendor/rquickjs-sys-patches/MONGO_SH_PATCHES.md), [the Node.js library](vendor/node-patches/MONGO_SH_PATCHES.md) and [libmongocrypt](vendor/mongocrypt-sys-patches/MONGO_SH_PATCHES.md).

## Coming from go-mongosh 1.x

This project was previously `go-mongosh`, written in Go. Version 2 is a rewrite:

- The binary is now `mongo-sh`.
- The connection string is a positional argument, as in mongosh. The old `-uri` flag and single-dash spellings such as `-eval` and `-quiet` are still accepted.
- Output now matches mongosh: strings in single quotes, `Long('5')`, `insertedIds: { '0': … }` and so on. Scripts that parsed the old output need updating.
- A script run (`--eval`, files) prints only its result; the banner is shown by the interactive shell.
- `db.auth()`, sessions, transactions, change streams, `--json` and script files are new.

## License

MIT. See [LICENSE](LICENSE). The Node.js library files have [their own licence](https://github.com/nodejs/node/blob/v24.24.0/LICENSE). libmongocrypt and libbson have the Apache License 2.0, and Intel's decimal library has the BSD licence. The release archives include these licences.
