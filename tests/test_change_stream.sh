#!/bin/bash
# Verify that resuming from the last consumed event does not skip queued events.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "${SCRIPT_DIR}/helpers.sh"

print_header "Change Stream Tests"

supports_change_streams=$(run_eval '
    const hello = db.adminCommand({hello: 1});
    Boolean(hello.setName || hello.msg === "isdbgrid");
')
if [ "$supports_change_streams" != "true" ]; then
    echo "  Skipped change stream checks on a standalone server."
    exit 0
fi

setup_test_db
on_exit() { teardown_test_db; }

output=$(run_eval "
    const database = db.getSiblingDB('${TEST_DB}');
    database.createCollection('events');
    const events = database.events;
    const startAtOperationTime = database.runCommand({ping: 1}).operationTime;
    events.insertMany([{_id: 1}, {_id: 2}], {writeConcern: {w: 'majority'}});

    function readEvent(stream) {
        for (let attempt = 0; attempt < 20; ++attempt) {
            const event = stream.tryNext();
            if (event) return event;
        }
        throw Error('Timed out waiting for a change stream event');
    }

    const original = events.watch([], {startAtOperationTime, batchSize: 2, maxAwaitTimeMS: 100});
    try {
        const first = readEvent(original);
        const token = original.getResumeToken();
        const resumed = events.watch([], {resumeAfter: token, batchSize: 2, maxAwaitTimeMS: 100});
        try {
            events.insertOne({_id: 3}, {writeConcern: {w: 'majority'}});
            const next = readEvent(resumed);
            const last = readEvent(resumed);
            print([
                EJSON.stringify(first._id) === EJSON.stringify(token),
                first.documentKey._id, next.documentKey._id, last.documentKey._id,
            ].join(','));
        } finally {
            resumed.close();
        }
    } finally {
        original.close();
    }
")
assert_equals "$output" "true,1,2,3" "resuming after event 1 delivers events 2 and 3 in order"

print_header "Interrupted and closed streams"

if supports_failpoints; then
    output=$(run_failpoint_eval "
        const events = db.getSiblingDB('${TEST_DB}').resumed;
        const readEvent = stream => {
            let event;
            while (!(event = stream.tryNext())) {}
            return event.documentKey._id;
        };
        const outcome = [];
        for (const [id, failure] of Object.entries({
            network: {closeConnection: true}, cursor: {errorCode: 43}, other: {errorCode: 96},
        })) {
            const stream = events.watch([], {maxAwaitTimeMS: 100});
            events.insertOne({_id: id + 1});
            readEvent(stream);
            events.insertOne({_id: id + 2});
            failNext(['getMore'], failure);
            try { outcome.push(readEvent(stream)); } catch (error) { outcome.push(error.code); }
            stream.close();
        }
        outcome.join(',');
    ")
    assert_equals "$output" "network2,cursor2,96" "streams resume after lost connections and cursors"
fi

(sleep 2; run_eval "db.getSiblingDB('${TEST_DB}').idle.insertOne({_id: 'late'})" >/dev/null) &
output=$(timeout 30 "${MONGOSH}" "${CONN_ARGS[@]}" --quiet --eval "
    const stream = db.getSiblingDB('${TEST_DB}').idle.watch([], {maxAwaitTimeMS: 50});
    const seen = [];
    stream.forEach(event => { seen.push(event.documentKey._id); return false; });
    seen.join(',') + ':' + stream.isClosed();
" 2>&1)
wait
assert_equals "$output" "late:true" "forEach waits on an idle stream"

print_summary
