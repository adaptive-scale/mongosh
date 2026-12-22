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
trap teardown_test_db EXIT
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

print_summary
