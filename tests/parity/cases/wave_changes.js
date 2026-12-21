const d = db.getSiblingDB("__DB__");
d.createCollection("c", {changeStreamPreAndPostImages: {enabled: true}});
d.c.insertOne({_id: 1, value: "old"});
const cursor = d.c.watch([], {fullDocument: "required", fullDocumentBeforeChange: "required", maxAwaitTimeMS: 100});
try {
    print("before writes", cursor.tryNext());
    d.c.replaceOne({_id: 1}, {_id: 1, value: "new"});
    d.c.deleteOne({_id: 1});
    const events = [];
    for (let attempt = 0; attempt < 30 && events.length < 2; attempt++) {
        const event = cursor.tryNext();
        if (event) events.push([event.operationType, event.fullDocumentBeforeChange, event.fullDocument]);
    }
    print(events);
} finally {
    cursor.close();
}
###
const d = db.getSiblingDB("__DB__");
d.createCollection("c");
const cursor = d.c.watch([], {batchSize: 2, maxAwaitTimeMS: 100});
let token;
try {
    print("before writes", cursor.tryNext());
    d.c.insertMany(Array.from({length: 8}, (_, id) => ({_id: id})));
    const ids = [];
    for (let attempt = 0; attempt < 40 && ids.length < 8; attempt++) {
        const event = cursor.tryNext();
        if (!event) continue;
        token = event._id;
        ids.push(event.documentKey._id);
    }
    print("initial", ids);
} finally {
    cursor.close();
}
d.c.insertMany([{_id: 8}, {_id: 9}]);
const resumed = d.c.watch([], {resumeAfter: token, batchSize: 2, maxAwaitTimeMS: 100});
try {
    const ids = [];
    for (let attempt = 0; attempt < 30 && ids.length < 2; attempt++) {
        const event = resumed.tryNext();
        if (event) ids.push(event.documentKey._id);
    }
    print("resumed", ids);
} finally {
    resumed.close();
}
