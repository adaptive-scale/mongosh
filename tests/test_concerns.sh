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
fi

print_summary
