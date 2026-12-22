// A shell Session in CRUD options must not cause work to run outside its transaction.
(async () => {
    const d = db.getSiblingDB("__DB__");
    const c = d.c;
    await c.insertOne({_id: 1, state: "committed"});
    const session = d.getMongo().startSession();
    const scoped = session.getDatabase(d.getName()).c;
    const options = {session};
    const filter = {_id: 1};
    const update = {$set: {state: "escaped"}};
    const replacement = {state: "escaped"};
    const state = collection => collection.find().sort({_id: 1}).toArray();
    try {
        await session.startTransaction();
        await scoped.insertOne({_id: 0, state: "pending"});
        for (const [label, attempt] of [
            ["insertMany", () => c.insertMany([{_id: 2}, {_id: 3}], options)],
            ["insert", () => c.insert({_id: 4}, options)],
            ["updateOne", () => c.updateOne(filter, update, options)],
            ["updateMany", () => c.updateMany(filter, update, options)],
            ["update", () => c.update(filter, update, options)],
            ["replaceOne", () => c.replaceOne(filter, replacement, options)],
            ["deleteOne", () => c.deleteOne(filter, options)],
            ["deleteMany", () => c.deleteMany(filter, options)],
            ["remove", () => c.remove(filter, options)],
            ["findOneAndUpdate", () => c.findOneAndUpdate(filter, update, options)],
            ["findOneAndReplace", () => c.findOneAndReplace(filter, replacement, options)],
            ["findOneAndDelete", () => c.findOneAndDelete(filter, options)],
            ["findAndModify", () => c.findAndModify({query: filter, update, session})],
            ["bulkWrite", () => c.bulkWrite([{insertOne: {document: {_id: 5}}}], options)],
            ["find", () => c.find({_id: 0}, {}, options)],
            ["findOne", () => c.findOne({_id: 0}, {}, options)],
            ["aggregate", () => c.aggregate([{$out: "escaped"}], options)],
            ["countDocuments", () => c.countDocuments({}, options)],
            ["count", () => c.count({}, options)],
            ["estimatedDocumentCount", () => c.estimatedDocumentCount(options)],
            ["distinct", () => c.distinct("_id", {}, options)],
            ["scoped update", () => scoped.updateOne({_id: 0}, update, options)],
        ]) {
            try {
                await attempt();
                print(label, "accepted");
            } catch (error) {
                print(label, error.name, error.message);
            }
        }
        print("inside", await state(scoped));
        print("outside before abort", await state(c), await d.getCollectionNames());
        await session.abortTransaction();
        print("outside after abort", await state(c), await d.getCollectionNames());
    } finally {
        await session.endSession();
    }
})()
###
// Supported collection handles preserve read-your-writes, isolation, commit and abort.
(async () => {
    const d = db.getSiblingDB("__DB__");
    const c = d.c;
    await c.insertMany([{_id: 1, state: "old"}, {_id: 2, state: "old"}, {_id: 3, state: "old"}]);
    const session = d.getMongo().startSession();
    const scoped = session.getDatabase(d.getName()).c;
    const state = collection => collection.find().sort({_id: 1}).toArray();
    try {
        await session.startTransaction();
        await scoped.insertMany([{_id: 6, state: "new", session: "projected"}, {_id: 7, state: "new"}]);
        await scoped.updateOne({_id: 1}, {$set: {state: "pending"}});
        await scoped.deleteMany({_id: 2});
        print("findOneAndUpdate", await scoped.findOneAndUpdate({_id: 3}, {$set: {state: "new"}}, {returnDocument: "after"}));
        await scoped.bulkWrite([
            {insertOne: {document: {_id: 8, state: "bulk"}}},
            {updateOne: {filter: {_id: 1}, update: {$set: {state: "bulk"}}}},
        ]);
        print("projection", await scoped.findOne({_id: 6}, {_id: 0, session: 1}));
        print("inside count", await scoped.countDocuments());
        print("outside before commit", await state(c));
        await session.commitTransaction();
        print("after commit", await state(c));

        await session.startTransaction();
        await scoped.replaceOne({_id: 1}, {state: "aborted"});
        await scoped.findOneAndDelete({_id: 3});
        await scoped.insertMany([{_id: 9, state: "aborted"}]);
        print("pending abort", await state(scoped));
        await session.abortTransaction();
        print("after abort", await state(c));
    } finally {
        await session.endSession();
    }
})()
###
// Spread options ignore inherited and non-enumerable session values; explicit false is invalid.
(async () => {
    const d = db.getSiblingDB("__DB__");
    const c = d.c;
    const session = d.getMongo().startSession();
    try {
        for (const [index, [label, options]] of [
            ["undefined", {session: undefined}],
            ["null", {session: null}],
            ["inherited", Object.create({session})],
            ["non-enumerable", Object.defineProperty({}, "session", {value: session})],
            ["false", {session: false}],
        ].entries()) {
            try {
                const result = await c.bulkWrite([{insertOne: {document: {_id: index}}}], options);
                print("bulkWrite", label, result.insertedCount);
            } catch (error) {
                print("bulkWrite", label, error.name, error.message);
            }
            try {
                const result = await c.findOne({_id: index}, {}, options);
                print("findOne", label, result);
            } catch (error) {
                print("findOne", label, error.name, error.message);
            }
        }
        print("stored", (await c.find().sort({_id: 1}).toArray()).map(doc => doc._id));
    } finally {
        await session.endSession();
    }
})()
###
// Explain and empty-batch paths must reject session options before sending a command.
(async () => {
    const c = db.getSiblingDB("__DB__").c;
    await c.insertOne({_id: 1, state: "old"});
    const session = db.getMongo().startSession();
    const options = {session, explain: true};
    try {
        for (const [label, attempt] of [
            ["find", () => c.find({_id: 1}, {}, options)],
            ["updateOne", () => c.updateOne({_id: 1}, {$set: {state: "new"}}, options)],
            ["deleteOne", () => c.deleteOne({_id: 1}, options)],
            ["findOneAndUpdate", () => c.findOneAndUpdate({_id: 1}, {$set: {state: "new"}}, options)],
            ["aggregate", () => c.aggregate([], options)],
            ["bulkWrite", () => c.bulkWrite([], {session})],
            ["insertMany", () => c.insertMany([], {session})],
        ]) {
            try {
                await attempt();
                print(label, "accepted");
            } catch (error) {
                print(label, error.name, error.message);
            }
        }
        print("stored", await c.findOne({_id: 1}));
    } finally {
        await session.endSession();
    }
})()
