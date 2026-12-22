#!/bin/bash
# Connection concern defaults and per-operation overrides.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "${SCRIPT_DIR}/helpers.sh"

print_header "Read and Write Concern Tests"

setup_test_db
trap teardown_test_db EXIT
db_expr="db.getSiblingDB('${TEST_DB}')"

print_group "Read concern sent on cursor commands"
output=$(run_eval "
    const database = $db_expr;
    const coll = database.concerns;
    coll.insertOne({value: 1});
    database.setProfilingLevel(2);
    database.getMongo().setReadConcern('majority');
    coll.find().comment('concern-find-default').toArray();
    coll.find().readConcern('local').comment('concern-find-override').toArray();
    coll.aggregate([], {comment: 'concern-aggregate-default'}).toArray();
    coll.aggregate([], {readConcern: {level: 'local'}, comment: 'concern-aggregate-override'}).toArray();
    database.getMongo().setReadConcern('local');
    const names = ['concern-find-default', 'concern-find-override', 'concern-aggregate-default', 'concern-aggregate-override'];
    names.map(comment => database.getCollection('system.profile')
        .findOne({'command.comment': comment})?.command.readConcern?.level ?? 'missing').join(',');
")
assert_equals "$output" "majority,local,majority,local" "find and aggregate propagate defaults and explicit overrides"

print_group "Database enumeration with a URI read concern"
separator="?"
if [[ "$MONGO_URI" == *\?* ]]; then separator="&"; fi
for level in majority available linearizable snapshot local; do
    output=$("${MONGOSH}" "${MONGO_URI}${separator}readConcernLevel=${level}" "${CONN_ARGS[@]:1}" --quiet --eval "
        const mongo = db.getMongo();
        const byInfo = mongo.getDBs().databases.some(entry => entry.name === '${TEST_DB}');
        [byInfo, mongo.getDBNames().includes('${TEST_DB}')].join(',');
    ")
    assert_equals "$output" "true,true" "Database listing works with readConcernLevel=${level}"
done

output=$("${MONGOSH}" "${MONGO_URI}${separator}readConcernLevel=majority" "${CONN_ARGS[@]:1}" --quiet --eval "
    const database = $db_expr;
    database.concerns.find().comment('uri-read-concern').toArray();
    database.getCollection('system.profile')
        .findOne({'command.comment': 'uri-read-concern'}).command.readConcern.level;
")
assert_equals "$output" "majority" "Data reads still inherit the URI read concern"

is_single_replica=$(run_eval '
    const hello = db.adminCommand({hello: 1});
    Boolean(hello.setName && hello.hosts.length === 1 && !hello.passives?.length && !hello.arbiters?.length);
')
if [ "$is_single_replica" = "true" ]; then
    print_group "Write concern from the connection URI"
    output=$("${MONGOSH}" "${MONGO_URI}${separator}w=2&wtimeoutMS=150" "${CONN_ARGS[@]:1}" --quiet --eval "
        const database = $db_expr;
        const coll = database.concerns;
        let problem = 'no error';
        try { coll.insertOne({_id: 'default'}); } catch (error) { problem = error.name; }
        const override = coll.insertOne({_id: 'override'}, {writeConcern: {w: 1}});
        const session = database.getMongo().startSession();
        session.startTransaction({writeConcern: {w: 1}});
        session.getDatabase('${TEST_DB}').concerns.insertOne({_id: 'transaction'});
        session.commitTransaction();
        session.endSession();
        [problem, coll.countDocuments({_id: 'default'}), override.acknowledged, coll.countDocuments({_id: 'transaction'})].join(',');
    ")
    assert_equals "$output" "MongoWriteConcernError,1,true,1" "URI concern applies to writes, and overrides and transactions work"

    print_group "Unsatisfied write concerns"
    failures='
        const failure = action => {
            try { action(); return "no error"; } catch (error) { return error.name; }
        };
        const summary = actions => Object.entries(actions)
            .filter(([, action]) => failure(action) !== "MongoWriteConcernError")
            .map(([name]) => name).join(",") || "all failed";
    '
    output=$(run_eval "$failures
        const database = $db_expr;
        const coll = database.concerns;
        const writeConcern = {w: 2, wtimeout: 50};
        summary({
            out: () => coll.aggregate([{\$out: 'concerns_out'}], {writeConcern}).toArray(),
            merge: () => coll.aggregate([{\$merge: 'concerns_out'}], {writeConcern}).toArray(),
            create: () => database.createCollection('concerns_new', {writeConcern}),
            index: () => coll.createIndex({value: 1}, {writeConcern}),
            command: () => database.runCommand({insert: 'concerns', documents: [{}], writeConcern}),
            createUser: () => database.createUser({user: 'concern', pwd: 'x', roles: []}, writeConcern),
            dropUser: () => database.dropUser('concern', writeConcern),
        });
    ")
    assert_equals "$output" "all failed" "Commands and cursors report an explicit concern that fails"

    output=$("${MONGOSH}" "${MONGO_URI}${separator}w=2&wtimeoutMS=50" "${CONN_ARGS[@]:1}" --quiet --eval "$failures
        const database = $db_expr;
        summary({
            create: () => database.createCollection('concerns_uri'),
            view: () => database.createView('concerns_view', 'concerns', []),
            index: () => database.concerns.createIndex({other: 1}),
            out: () => database.concerns.aggregate([{\$out: 'concerns_out'}]).toArray(),
            drop: () => database.concerns_out.drop(),
        }) + ';' + database.runCommand({insert: 'concerns', documents: [{}]}).ok;
    ")
    assert_equals "$output" "all failed;1" "Schema helpers inherit the URI concern and raw commands do not"
fi

has_failpoints=$(run_eval 'try { db.adminCommand({getParameter: 1, enableTestCommands: 1}).enableTestCommands } catch { false }')
if [ "$is_single_replica" = "true" ] && [ "$has_failpoints" = "true" ]; then
    print_group "Retries and partial bulk results"
    output=$("${MONGOSH}" "${MONGO_URI}${separator}appName=concern-test" "${CONN_ARGS[@]:1}" --quiet --eval "
        const coll = $db_expr.retries;
        const fail = (failCommands, data) => db.adminCommand({configureFailPoint: 'failCommand', mode: {times: 1},
            data: {failCommands, appName: 'concern-test', ...data}});
        fail(['insert'], {writeConcernError: {code: 189, errmsg: 'stepdown'}, errorLabels: ['RetryableWriteError']});
        const retried = coll.insertOne({_id: 1}).acknowledged;
        fail(['update'], {closeConnection: true});
        let partial;
        try {
            coll.bulkWrite([{insertOne: {document: {_id: 2}}}, {updateMany: {filter: {}, update: {\$set: {a: 1}}}}]);
        } catch (error) {
            partial = [error.name, error.result.insertedCount, error.result.insertedIds[0]];
        }
        [retried, ...partial].join(',');
    ")
    assert_equals "$output" "true,MongoBulkWriteError,1,2" "Retryable concern errors are retried and network errors keep the partial result"
fi

print_summary
