const d = db.getSiblingDB("__DB__");
const mongo = db.getMongo();
d.c.insertOne({_id: 1});
const session = mongo.startSession();
try {
    print("before", mongo.getReadPrefMode(), session.hasEnded());
    mongo.setSecondaryOk(false);
    print("after", mongo.getReadPrefMode(), session.hasEnded());
    try {
        print(session.getDatabase(d.getName()).c.findOne());
    } catch (error) {
        print(error.name, error.message);
    }
    const later = mongo.startSession();
    try {
        mongo.setSecondaryOk(false);
        print("later", later.hasEnded(), later.getDatabase(d.getName()).c.findOne());
    } finally {
        later.endSession();
    }
} finally {
    session.endSession();
}
###
const d = db.getSiblingDB("__DB__");
const password = "fixture@p:ss/w ?#%+=";
const host = db.getMongo().getURI().match(/^mongodb:\/\/(?:[^/]*@)?([^/?]+)/)[1];
const base = "mongodb://" + host + "/" + d.getName();
const uri = "mongodb://wave:" + encodeURIComponent(password) + "@" + host + "/" + d.getName();
d.createUser({user: "wave", pwd: password, roles: ["readWrite"]});
d.c.insertOne({_id: 1});
try {
    const connections = [
        () => new Mongo(uri),
        () => connect(base, "wave", password).getMongo(),
    ];
    for (const create of connections) {
        const mongo = create();
        try {
            print(mongo.getDB(d.getName()).c.findOne());
        } finally {
            mongo.close();
        }
    }
} finally {
    void d.dropUser("wave");
}
###
const d = db.getSiblingDB("__DB__");
const host = db.getMongo().getURI().match(/^mongodb:\/\/(?:[^/]*@)?([^/?]+)/)[1];
const uri = "mongodb://" + host + "/" + d.getName();
d.createUser({user: "wave", pwd: "fixture-password", roles: ["read"], mechanisms: ["SCRAM-SHA-1"]});
d.createUser({user: "scram256", pwd: "fixture-password", roles: ["read"], mechanisms: ["SCRAM-SHA-256"]});
d.c.insertOne({_id: 1});
try {
    for (const mechanism of ["DEFAULT", "SCRAM-SHA-1", "SCRAM-SHA-256"]) {
        const mongo = new Mongo(uri);
        const connection = mongo.getDB(d.getName());
        try {
            try {
                print(mechanism, connection.auth({user: "wave", pwd: "fixture-password", mechanism}));
            } catch (error) {
                print(mechanism, error.name, error.code, error.codeName);
            }
            try {
                print("read", connection.c.findOne());
            } catch (error) {
                print("read", error.name, error.code);
            }
        } finally {
            mongo.close();
        }
    }
    const mongo = new Mongo(uri);
    try {
        const connection = mongo.getDB(d.getName());
        connection.auth({user: "wave", pwd: "fixture-password", mechanism: "SCRAM-SHA-1"});
        print("switch to DEFAULT", connection.auth({user: "scram256", pwd: "fixture-password", mechanism: "DEFAULT"}));
        print("authenticated", connection.runCommand({connectionStatus: 1}).authInfo.authenticatedUsers.map(user => user.user));
    } finally {
        mongo.close();
    }
} finally {
    d.dropUser("wave");
    void d.dropUser("scram256");
}
###
const d = db.getSiblingDB("__DB__");
const host = db.getMongo().getURI().match(/^mongodb:\/\/(?:[^/]*@)?([^/?]+)/)[1];
const uri = "mongodb://wave:fixture-password@" + host + "/" + d.getName();
d.createUser({user: "wave", pwd: "fixture-password", roles: ["read"]});
d.c.insertOne({_id: 1});
async function reportClose(label, mongo) {
    const result = mongo.close();
    print(label, JSON.stringify(result), Object.prototype.toString.call(result), result instanceof Promise,
        typeof result.then, typeof result.catch, typeof result.finally, String(await result));
}
async function checkConnections() {
    try {
        const mongo = new Mongo(uri);
        const collection = mongo.getDB(d.getName()).c;
        print("before close", collection.findOne());
        await reportClose("close", mongo);
        try {
            collection.findOne();
        } catch (error) {
            print("after close", error.name);
        }
        await reportClose("close again", mongo);
        print("original connection", d.c.findOne());
        const reopened = connect(uri);
        try {
            print("reconnected", reopened.c.findOne());
        } finally {
            await reportClose("reconnected close", reopened.getMongo());
        }
        await reportClose("reconnected close again", reopened.getMongo());
        try {
            reopened.c.findOne();
        } catch (error) {
            print("after reconnected close", error.name);
        }
        print("original after both", d.c.findOne());
    } finally {
        void d.dropUser("wave");
    }
}
checkConnections();
###
const d = db.getSiblingDB("__DB__");
const mongo = db.getMongo();
d.c.insertOne({_id: 1});
const session = mongo.startSession();
try {
    print("before", mongo.getReadPrefMode(), session.hasEnded());
    d.setSecondaryOk(false);
    print("after", mongo.getReadPrefMode(), session.hasEnded());
    try {
        print(session.getDatabase(d.getName()).c.findOne());
    } catch (error) {
        print(error.name, error.message);
    }
    const later = mongo.startSession();
    try {
        d.setSecondaryOk(false);
        print("later", later.hasEnded(), later.getDatabase(d.getName()).c.findOne());
    } finally {
        later.endSession();
    }
} finally {
    session.endSession();
}
###
const mongo = db.getMongo();
const d = mongo.getDB("__DB__");
const session = mongo.startSession();
try {
    const sessionDb = session.getDatabase(d.getName());
    print("database and collection identity",
        mongo.getDB(d.getName()) === d,
        d.getSiblingDB(d.getName()) === d,
        d.c === d.getCollection("c"),
        d.c.find() === d.c.find());
    print("session database identity",
        sessionDb === session.getDatabase(d.getName()),
        sessionDb === d, sessionDb.c === d.c,
        sessionDb.c === sessionDb.getCollection("c"));
} finally {
    session.endSession();
}
###
const d = db.getSiblingDB("__DB__");
const host = db.getMongo().getURI().match(/^mongodb:\/\/(?:[^/]*@)?([^/?]+)/)[1];
d.createUser({user: "wave", pwd: "fixture-password", roles: ["read"]});
try {
    d.c.insertOne({_id: 1});
    const mongo = new Mongo("mongodb://wave:fixture-password@" + host + "/" + d.getName());
    try {
        try {
            mongo.getDB(d.getName()).c.insertOne({_id: 2});
            print("inserted with read-only credentials");
        } catch (error) {
            print(error.name, error.code);
            // Keep the command field order while omitting volatile session and clock values.
            const fields = error.message.match(/(?:insert|documents|ordered|lsid|txnNumber|\$clusterTime|\$db):/g);
            print(fields);
        }
    } finally {
        mongo.close();
    }
    print(d.c.find().sort({_id: 1}).toArray());
} finally {
    void d.dropUser("wave");
}
###
// A failed login leaves the connection as it was.
const uri = db.getMongo().getURI();
const mongo = new Mongo(uri + (uri.includes("?") ? "&" : "/?") + "readConcernLevel=local");
mongo.setReadConcern("majority");
const before = mongo.getURI();
try { mongo.getDB("admin").auth("missing-user", "invalid"); } catch (error) { print(error.name, error.codeName); }
print(mongo.getURI() === before, mongo.getReadConcern(), mongo.getDB("admin").runCommand({ping: 1}).ok);
mongo.close();
###
const secret = "parity-password:with@reserved";
try {
    new Mongo("mongodb://trial-user:" + encodeURIComponent(secret) + "@/");
} catch (error) {
    print(error.name, error.message.includes(secret), error.message.includes(encodeURIComponent(secret)));
}
