#!/bin/bash
# Tests for connection and basic CLI functionality
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "${SCRIPT_DIR}/helpers.sh"

print_header "Connection & CLI Tests"

# ──────────────────────────────────────────────
print_group "Version flag"
# ──────────────────────────────────────────────
output=$("${MONGOSH}" --version 2>&1)
assert_contains "$output" "^[0-9][0-9]*\.[0-9][0-9]*\.[0-9]" "version flag prints the version number"

# ──────────────────────────────────────────────
print_group "Basic connectivity"
# ──────────────────────────────────────────────
output=$(run_eval "1 + 1")
assert_contains "$output" "2" "eval simple arithmetic"

output=$(run_eval "['hello', 'world'].join(' ')")
assert_contains "$output" "hello world" "eval string expression"

# ──────────────────────────────────────────────
print_group "Server info"
# ──────────────────────────────────────────────
output=$(run_eval "db.version()")
assert_contains "$output" "." "db.version() returns a version string"

output=$(run_eval "db.getName()")
exit_code=$?
assert_exit_success "$exit_code" "db.getName() exits successfully"

# ──────────────────────────────────────────────
print_group "Quiet mode"
# ──────────────────────────────────────────────
output=$("${MONGOSH}" "${CONN_ARGS[@]}" --quiet --eval "1+1" 2>&1)
assert_not_contains "$output" "Connecting to" "quiet mode suppresses banner"

# Like mongosh, a script run (--eval or a file) prints only its result; the
# banner belongs to the interactive shell.
output=$("${MONGOSH}" "${CONN_ARGS[@]}" --eval "1+1" 2>&1)
assert_equals "$output" "2" "--eval prints only the result"

output=$("${MONGOSH}" "${CONN_ARGS[@]}" --quiet < /dev/null 2>&1)
assert_not_contains "$output" "Connecting to" "quiet interactive start suppresses banner"

output=$("${MONGOSH}" "${CONN_ARGS[@]}" < /dev/null 2>&1)
assert_contains "$output" "Using MongoDB" "interactive start shows the banner"

# ──────────────────────────────────────────────
print_group "Print and console functions"
# ──────────────────────────────────────────────
output=$(run_eval "print('test_output_123')")
assert_contains "$output" "test_output_123" "print() outputs to stdout"

output=$(run_eval "console.log('console_test_456')")
assert_contains "$output" "console_test_456" "console.log() outputs to stdout"

# ──────────────────────────────────────────────
print_group "Error handling"
# ──────────────────────────────────────────────
output=$(run_eval "undefinedVariable.foo()" 2>&1; echo "EXIT:$?")
assert_contains "$output" "Error" "undefined variable produces error"

output=$(run_eval '
    const secret = "parity-password:with@reserved";
    try {
        new Mongo("mongodb://trial-user:" + encodeURIComponent(secret) + "@/");
        print("unexpected connection");
    } catch (error) {
        print("malformed URI rejected");
        print(error.message.includes(secret) || error.message.includes(encodeURIComponent(secret)));
    }
')
assert_equals "$output" $'malformed URI rejected\nfalse' "malformed URI errors redact the password"

output=$(for delimiter in / '?' '#' @; do
    "$MONGOSH" "mongodb://trial-user:first${delimiter}second@127.0.0.1:1/" --eval 1 2>&1 || true
done)
assert_not_contains "$output" "first" "unescaped password delimiters do not expose the start of the password"
assert_not_contains "$output" "second" "unescaped password delimiters do not expose the end of the password"

# ──────────────────────────────────────────────
print_group "Connection made with db = connect() in a --nodb shell"
# ──────────────────────────────────────────────
# Adaptive starts mongo-sh this way so the password stays off the command line.
nodb_init="$(mktemp)"
on_exit() { rm -f "$nodb_init"; }
printf 'db = connect(%s, %s, %s);\n' "\"${MONGO_URI}\"" "\"${MONGO_USER}\"" "\"${MONGO_PASS}\"" > "$nodb_init"
output=$(printf 'show dbs\nuse admin\ndb.getName()\nshow collections\n' | "${MONGOSH}" --nodb --quiet --shell "$nodb_init" 2>&1)
assert_not_contains "$output" "No connected database" "use and show work on the connection from db = connect()"
assert_contains "$output" "config" "show dbs lists the databases of that connection"
assert_contains "$output" "switched to db admin" "use switches database on that connection"
assert_contains "$output" "system.version" "show collections lists the collections of the new database"

output=$(printf 'show dbs\n' | "${MONGOSH}" --nodb --quiet 2>&1)
assert_contains "$output" "No connected database" "show dbs without a connection still reports an error"

print_group "Failed authentication preserves the active connection"
output=$(run_eval "
    const original = db.getMongo();
    const originalUri = original.getURI();
    const separator = originalUri.includes('?') ? '&' : '?';
    const candidate = new Mongo(originalUri + separator + 'readConcernLevel=local');
    let outcome;
    try {
        candidate.setReadConcern('majority');
        const before = candidate.getURI();
        let reason;
        try {
            candidate.getDB('admin').auth('missing-quality-user', 'invalid-password');
        } catch (error) {
            reason = error.name;
        }
        outcome = [reason, candidate.getURI() === before, candidate.getReadConcern(),
            candidate.getDB('admin').runCommand({ping: 1}).ok].join(',');
    } finally {
        candidate.close();
    }
    outcome;
")
assert_equals "$output" "MongoServerError,true,majority,1" "failed login keeps authentication and connection settings"

# ──────────────────────────────────────────────
print_group "Output failures and error text"
# ──────────────────────────────────────────────
status=0
output=$("$MONGOSH" --nodb --quiet --eval 'print(1); print(2)' 2>&1 >/dev/full) || status=$?
assert_equals "$status" "1" "a failed write ends the script with an error"
assert_contains "$output" "cannot write output" "a failed write is reported"

output=$("$MONGOSH" --nodb --quiet --eval 'for (let i = 0; i < 30000; i++) print(i)' 2>&1 | head -1; echo "${PIPESTATUS[0]}")
assert_equals "$output" $'0\n0' "a reader may close the pipe early"

output=$( (sleep 0.3; printf '.help\n.help\nthrow 1\n') | "$MONGOSH" --nodb --quiet 2>&1 >&- || true)
assert_not_contains "$output" "panicked" "the REPL survives a closed output"

output=$("$MONGOSH" --nodb --quiet --json --eval 'const e = new Error("loop"); e.self = e; throw e' 2>&1 || true)
assert_contains "$output" "Converting circular structure to EJSON" "--json explains an error it cannot serialize"

output=$("$MONGOSH" --nodb --quiet --eval 'throw new Error("\ud800 broken")' 2>&1 || true)
assert_equals "$output" $'Error: \ufffd broken' "a lone surrogate in an error message is replaced"

output=$("$MONGOSH" --nodb --quiet --json --eval 'throw new Error("\ud800 broken")' 2>&1 || true)
assert_contains "$output" '"message": ".ud800 broken"' "--json keeps a lone surrogate escaped"

print_summary
exit $?
