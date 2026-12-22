const d = db.getSiblingDB("__DB__");
d.setProfilingLevel(2);
try {
    for (const [label, database] of [["current", d.getName()], ["other", d.getName() + "_other"]]) {
        const command = {
            aggregate: 1, $db: database, pipeline: [{$documents: [{value: 42}]}], cursor: {}, comment: label,
        };
        const result = d.runCommand(command);
        print(label, result.cursor.ns, result.cursor.firstBatch, "input preserved", command.$db === database);
        const profile = d.system.profile.aggregate([
            {$match: {"command.aggregate": 1, "command.comment": label}},
            {$project: {_id: 0, ns: 1, dbFields: {$filter: {
                input: {$objectToArray: "$command"}, as: "field", cond: {$eq: ["$$field.k", {$literal: "$db"}]},
            }}}},
        ]).next();
        print("profile destination", profile.ns, "database fields", profile.dbFields);
    }
} finally {
    void d.setProfilingLevel(0);
}
