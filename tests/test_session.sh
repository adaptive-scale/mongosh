#!/bin/bash
# Session behavior against a replica set or sharded deployment.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "${SCRIPT_DIR}/helpers.sh"

print_header "Session and Transaction Tests"

supports_transactions=$(run_eval '
    const hello = db.adminCommand({hello: 1});
    Boolean(hello.setName || hello.msg === "isdbgrid");
')
if [ "$supports_transactions" != "true" ]; then
    echo "  Skipped transaction checks on a standalone server."
    exit 0
fi

setup_test_db
on_exit() { teardown_test_db; }
run_eval "db.getSiblingDB('${TEST_DB}').createCollection('transactions')" >/dev/null

output=$(run_eval "
    const session = db.getMongo().startSession();
    const writes = session.getDatabase('${TEST_DB}').transactions;
    const reader = db.getSiblingDB('${TEST_DB}').transactions;
    let reason = 'no error';
    try {
        await session.withTransaction(async () => {
            writes.insertOne({_id: 'before'});
            await Promise.resolve();
            writes.insertOne({_id: 'after'});
            throw Error('rollback');
        });
    } catch (error) {
        reason = error.message;
    } finally {
        session.endSession();
    }
    reason + ':' + reader.countDocuments({});
")
assert_equals "$output" "rollback:0" "rejected async transaction rolls back every write"

output=$(run_eval "
    const session = db.getMongo().startSession();
    const writes = session.getDatabase('${TEST_DB}').transactions;
    const reader = db.getSiblingDB('${TEST_DB}').transactions;
    const completion = session.withTransaction(async () => {
        writes.insertOne({_id: 'committed'});
        await new Promise(resolve => setTimeout(resolve, 1));
        writes.updateOne({_id: 'committed'}, {\$set: {ready: true}});
        return reader.findOne({_id: 'committed'}) === null ? 'done' : 'visible too early';
    });
    const result = typeof completion + ':' + completion;
    session.endSession();
    result + ':' + reader.countDocuments({ready: true});
")
assert_equals "$output" "string:done:1" "fulfilled async transaction returns its value after the final write commits"

output=$(run_eval "
    const session = db.getMongo().startSession();
    let attempts = 0;
    let reason = 'no error';
    try {
        await session.withTransaction(async () => {
            attempts++;
            const error = Error('custom label');
            error.hasErrorLabel = label => label === 'TransientTransactionError';
            throw error;
        });
    } catch (error) {
        reason = error.message;
    } finally {
        session.endSession();
    }
    reason + ':' + attempts;
")
assert_equals "$output" "custom label:1" "only driver errors make withTransaction retry its callback"

output=$(run_eval "
    const [session, blocker] = [db.getMongo().startSession(), db.getMongo().startSession()];
    const documents = owner => owner.getDatabase('${TEST_DB}').transactions;
    let attempts = 0;
    blocker.startTransaction();
    documents(blocker).insertOne({_id: 'retried', by: 'blocker'});
    const result = await session.withTransaction(async () => {
        await Promise.resolve();
        try {
            attempts++;
            documents(session).insertOne({_id: 'retried', by: 'session'});
        } finally {
            if (attempts === 1) blocker.abortTransaction();
        }
        return 'retried';
    });
    session.endSession();
    blocker.endSession();
    result + ':' + attempts;
")
assert_equals "$output" "retried:2" "a write conflict retries the transaction callback"

output=$(run_eval "
    const session = db.getMongo().startSession();
    const result = session.withTransaction(() => 42);
    session.endSession();
    typeof result + ':' + result;
")
assert_equals "$output" "number:42" "synchronous transaction returns the callback value"

output=$(run_eval "
    const session = db.getMongo().startSession();
    const scoped = session.getDatabase('${TEST_DB}').transactions;
    const outside = db.getSiblingDB('${TEST_DB}').transactions;
    const filter = {_id: 'nullish-session'};
    let updated, visibleInside, visibleOutside;
    try {
        session.startTransaction();
        scoped.insertMany([filter], {session: null});
        updated = scoped.updateOne(filter, {\$set: {ok: true}}, {session: undefined}).modifiedCount;
        visibleInside = scoped.findOne(filter, {}, {session: null}).ok;
        visibleOutside = outside.countDocuments(filter);
        session.abortTransaction();
    } finally {
        session.endSession();
    }
    [updated, visibleInside, visibleOutside, outside.countDocuments(filter)].join(':');
")
assert_equals "$output" "1:true:0:0" "nullish operation options preserve the collection's bound transaction"

print_header "Read concern and transaction options"

# Print the read concern fields the server received for a commented command.
profiled="
    const database = db.getSiblingDB('${TEST_DB}');
    const concernOf = comment => {
        const {command} = database.system.profile.findOne({'command.comment': comment});
        return Object.keys(command.readConcern || {}).sort().join('+');
    };
"

output=$(run_eval "
    ${profiled}
    database.setProfilingLevel(2);
    const session = db.getMongo().startSession();
    const scoped = session.getDatabase('${TEST_DB}');
    scoped.causal.insertOne({_id: 1});
    scoped.causal.find().comment('causal-plain').toArray();
    scoped.causal.find().readConcern('majority').comment('causal-level').toArray();
    session.endSession();
    const independent = db.getMongo().startSession({causalConsistency: false});
    const other = independent.getDatabase('${TEST_DB}');
    other.causal.insertOne({_id: 2});
    other.causal.find().comment('not-causal').toArray();
    independent.endSession();
    database.setProfilingLevel(0);
    [concernOf('causal-plain'), concernOf('causal-level'), concernOf('not-causal')].join('|');
")
assert_equals "$output" "afterClusterTime|afterClusterTime+level|" "causal sessions send afterClusterTime"

output=$(run_eval "
    db.getMongo().setReadConcern('majority');
    const session = db.getMongo().startSession({snapshot: true});
    const count = session.getDatabase('${TEST_DB}').causal.find().toArray().length;
    session.endSession();
    count;
")
assert_equals "$output" "2" "snapshot sessions accept a connection read concern"

output=$(run_eval "
    db.getMongo().setReadPref('secondaryPreferred');
    const session = db.getMongo().startSession();
    const scoped = session.getDatabase('${TEST_DB}').causal;
    session.startTransaction({readPreference: {mode: 'primary'}});
    const count = scoped.find().toArray().length;
    session.commitTransaction();
    session.endSession();
    count;
")
assert_equals "$output" "2" "the transaction read preference overrides the connection"

output=$(run_eval "
    db.getMongo().setWriteConcern({w: 50, wtimeout: 100});
    const commit = options => {
        const session = db.getMongo().startSession();
        let outcome = 'committed';
        session.startTransaction(options);
        session.getDatabase('${TEST_DB}').causal.insertOne({});
        try { session.commitTransaction(); } catch (error) { outcome = error.name; }
        session.endSession();
        return outcome;
    };
    [commit(), commit({writeConcern: {w: 1}})].join(':');
")
assert_equals "$output" "MongoWriteConcernError:committed" "commits use the connection write concern unless overridden"

print_header "Cleanup on exit"

run_eval "
    const session = db.getMongo().startSession();
    session.startTransaction();
    session.getDatabase('${TEST_DB}').causal.updateOne({_id: 1}, {\$set: {locked: true}});
    globalThis.cursor = db.getSiblingDB('${TEST_DB}').causal.find().batchSize(1);
    cursor.next();
    quit(0);
" >/dev/null
output=$(run_eval "
    const cursors = db.getSiblingDB('admin').aggregate([
        {\$currentOp: {idleCursors: true, allUsers: true}},
        {\$match: {type: 'idleCursor', ns: '${TEST_DB}.causal'}}
    ]).toArray().length;
    const {modifiedCount} = db.getSiblingDB('${TEST_DB}').causal.updateOne(
        {_id: 1}, {\$set: {free: true}}, {maxTimeMS: 2000}
    );
    cursors + ':' + modifiedCount;
")
assert_equals "$output" "0:1" "quitting closes cursors and aborts the open transaction"

print_summary
