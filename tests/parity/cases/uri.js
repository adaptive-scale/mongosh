for (const [label, uri] of [
  ["empty host", "mongodb://"],
  ["nonnumeric port", "mongodb://127.0.0.1:abc/"],
  ["out-of-range port", "mongodb://127.0.0.1:99999/"],
  ["empty host with user", "mongodb://trial-user@/"],
]) {
  try {
    new Mongo(uri);
    print(label, "accepted");
  } catch (error) {
    print(label, error.name, error.message.replace(/mongodb:\/\/[^@\s]*@/g, "mongodb://<credentials>@"));
  }
}
###
for (const [label, query] of [
  ["unknown option", "trialUnknownOption=1"],
  ["invalid timeout", "serverSelectionTimeoutMS=abc"],
  ["invalid pool size", "maxPoolSize=abc"],
  ["invalid boolean", "directConnection=notbool"],
]) {
  try {
    new Mongo("mongodb://127.0.0.1:1/?" + query);
    print(label, "accepted");
  } catch (error) {
    print(label, error.name, error.message);
  }
}
###
for (const [label, query] of [
  ["unknown read preference", "readPreference=bogusPref"],
  ["unknown auth mechanism", "authMechanism=NOT_A_MECHANISM"],
  ["incompatible load balancing", "loadBalanced=true&replicaSet=rs0"],
]) {
  try {
    new Mongo("mongodb://127.0.0.1:1/?serverSelectionTimeoutMS=800&" + query);
    print(label, "accepted");
  } catch (error) {
    print(label, error.name, error.message);
  }
}
###
try {
  new Mongo("mongodb+srv://localhost:27017/");
  print("accepted");
} catch (error) {
  print(error.name, error.message);
}
###
try {
  new Mongo("not-a-mongodb-uri", {serverSelectionTimeoutMS: 800});
  print("accepted");
} catch (error) {
  print(error.name, error.message);
}
for (const uri of ["http://127.0.0.1:1", "mongodb://"]) {
  try {
    new Mongo(uri, {});
  } catch (error) {
    print(error.name, error.message);
  }
}
###
try {
  new Mongo(db.getMongo().getURI(), {serverSelectionTimeoutMS: 800});
  print("accepted");
} catch (error) {
  print(error.name, /keyVaultNamespace|encrypt|FLE/i.test(error.message));
}
try {
  new Mongo(db.getMongo().getURI(), {keyVaultNamespace: "vault.keys"});
} catch (error) {
  print(error.name, error.message);
}
###
const uri = db.getMongo().getURI();
for (const [label, value] of [["majority", "majority"], ["JSON", JSON.stringify({w: "majority"})], ["empty", ""]]) {
  try {
    const mongo = new Mongo(uri + (uri.includes("?") ? "&" : "?") + "writeConcern=" + encodeURIComponent(value));
    print(label, "ping", mongo.getDB("__DB__").runCommand({ping: 1}).ok);
    print("write concern", JSON.stringify(mongo.getWriteConcern()));
    mongo.close();
  } catch (error) {
    print(label, error.name, error.message);
  }
}
###
const uri = db.getMongo().getURI();
const [address, query = ""] = uri.split("?");
const options = query.split("&").filter(option => option && !option.toLowerCase().startsWith("appname="));
try {
  const mongo = new Mongo(address + "?" + [...options, "appName="].join("&"));
  print("ping", mongo.getDB("__DB__").runCommand({ping: 1}).ok);
  mongo.close();
} catch (error) {
  print(error.name, error.message);
}
###
const uri = db.getMongo().getURI();
const [address, query = ""] = uri.split("?");
const options = query.split("&").filter(option => option && !option.toLowerCase().startsWith("appname="));
const mongo = new Mongo(address + "?" + options.join("&"));
print("ping", mongo.getDB("__DB__").runCommand({ping: 1}).ok);
print("implicit appName in getURI", /[?&]appName=/i.test(mongo.getURI()));
mongo.close();
const explicit = new Mongo(address + "?" + [...options, "appName=parity-client"].join("&"));
print("explicit appName in getURI", /[?&]appName=parity-client(?:&|$)/.test(explicit.getURI()));
explicit.close();
###
const uri = db.getMongo().getURI();
const [address, query = ""] = uri.split("?");
const options = query.split("&").filter(option => option && !/^(?:replicaSet|directConnection)=/i.test(option));
options.push("directConnection=true", "replicaSet=" + encodeURIComponent(db.hello().setName));
const mongo = new Mongo(address + "?" + options.join("&"));
print("ping", mongo.getDB("__DB__").runCommand({ping: 1}).ok);
mongo.close();
###
// These URI validation and compression cases work with either shell's packaged codecs.
const uri = db.getMongo().getURI();
for (const [id, compressors] of [
    [1, "zlib"], [4, "zlib,snappy"], [6, "none"], [7, "none,zlib"],
    [8, "ZLIB"], [9, "bogus"], [10, ""],
]) {
    const label = compressors || "(empty)";
    let mongo;
    try {
        mongo = new Mongo(uri + (uri.includes("?") ? "&" : "?") + "compressors=" + compressors);
        const c = mongo.getDB("__DB__").compressed;
        print(label, c.insertOne({_id: id, text: "data".repeat(1024)}).acknowledged, c.findOne({_id: id}).text.length);
    } catch (error) {
        print(label, mongo ? "operation" : "constructor", error.name, error.dependencyName ?? null);
    } finally {
        if (mongo) mongo.close();
    }
}
print("stored ids", db.getSiblingDB("__DB__").compressed.find().sort({_id: 1}).toArray().map(doc => doc._id));
###
// This build ships Snappy and Zstandard. The reference package requires optional Node modules.
const uri = db.getMongo().getURI();
for (const [id, compressors] of [[2, "snappy"], [3, "zstd"], [5, "snappy,zlib"]]) {
    const mongo = new Mongo(uri + (uri.includes("?") ? "&" : "?") + "compressors=" + compressors);
    try {
        const c = mongo.getDB("__DB__").compressed;
        print(compressors, c.insertOne({_id: id, text: "data".repeat(1024)}).acknowledged, c.findOne({_id: id}).text.length);
    } catch (error) {
        print(compressors, "operation", error.name, error.dependencyName ?? null);
    } finally {
        mongo.close();
    }
}
print("stored ids", db.getSiblingDB("__DB__").compressed.find().sort({_id: 1}).toArray().map(doc => doc._id));
