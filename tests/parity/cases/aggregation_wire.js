const d = db.getSiblingDB("__DB__");
const documents = [1, 2, 3, 4, 5].map(_id => ({_id}));
d.c.insertMany(documents);
d.setProfilingLevel(2);
try {
    for (const [target, collection, pipeline] of [
        [d.c, "c", [{$sort: {_id: 1}}]],
        [d, 1, [{$documents: documents}]],
    ]) {
        for (const [label, options] of [
            ["nested", {cursor: {batchSize: 2}}],
            ["top level", {batchSize: 2}],
            ["override", {batchSize: 1, cursor: {batchSize: 2}}],
            ["zero", {cursor: {batchSize: 0}}],
        ]) {
            const comment = collection + " " + label;
            const cursor = target.aggregate(pipeline, {...options, comment});
            const ids = [];
            const remaining = [];
            for (let i = 0; i < documents.length; i++) {
                ids.push(cursor.next()._id);
                remaining.push(cursor.objsLeftInBatch());
            }
            print(comment, ids, "buffered after each next", remaining, "exhausted", !cursor.hasNext());
            const initial = d.system.profile.findOne({"command.aggregate": collection, "command.comment": comment});
            print("initial", initial.command.cursor, initial.nreturned);
            if (collection === "c") {
                const more = d.system.profile.find({op: "getmore", "originatingCommand.comment": comment})
                    .sort({$natural: 1}).toArray();
                print("getMore", more.map(entry => [String(entry.command.batchSize), entry.nreturned]));
            }
            cursor.close();
            if (options.cursor) print("input batch size", options.cursor.batchSize);
        }
        try {
            target.aggregate(pipeline, {cursor: false}).toArray();
        } catch (error) {
            print("invalid cursor", error.name, error.message);
        }
    }
} finally {
    void d.setProfilingLevel(0);
}
