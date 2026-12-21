print("hello", db.hello().isWritablePrimary);
for (const [label, result] of [["db.isMaster", db.isMaster()], ["rs.isMaster", rs.isMaster()]]) {
  print(label, result.ismaster, result.isWritablePrimary, result.ok);
}
print("raw isMaster has alias", "isWritablePrimary" in db.runCommand({isMaster: 1}));
###
try {
  const result = db.currentOp({$truncateOps: true});
  print(result.ok, Array.isArray(result.inprog));
} catch (error) {
  print(error.name, String(error.code), String(error.codeName));
}
###
print("getLastError", JSON.stringify(db.getLastError()));
const result = db.getLastErrorObj();
print("getLastErrorObj", result.ok, "errorResponse" in result, "$clusterTime" in result);
###
const d = db.getSiblingDB("__DB__");
const mongo = d.getMongo();
d.createCollection("c");
d.setProfilingLevel(2);
try {
  mongo.setWriteConcern({w: "majority", j: true});
  for (const [label, update] of [
    ["timeout only", {wtimeout: 5000}],
    ["empty object", {}],
    ["undefined field", {j: undefined}],
    ["positional w", 1],
    ["journal off", {j: false}],
    ["clear timeout", {wtimeout: null}],
    ["legacy fsync", {fsync: true}],
  ]) {
    mongo.setWriteConcern(update);
    const updated = mongo.getWriteConcern();
    print(label, "getter", [updated.w, updated.j, updated.wtimeout]);
    d.c.insertOne({_id: label}, {comment: label});
    const {command} = d.system.profile.findOne({"command.insert": "c", "command.comment": label});
    const sent = command.writeConcern;
    print(label, "command", [sent.w, sent.j, sent.wtimeout]);
  }
  print("inserted", d.c.countDocuments());
} finally {
  void d.setProfilingLevel(0);
}
###
const d = db.getSiblingDB("__DB__");
const mongo = d.getMongo();
d.c.insertOne({_id: 1});
d.setProfilingLevel(2);
try {
  for (const [label, level] of [["before", "majority"], ["after", null]]) {
    mongo.setReadConcern(level);
    print(label, "getter", String(mongo.getReadConcern()));
    print(label, "documents", d.c.find().comment(label).toArray());
    const {command} = d.system.profile.findOne({"command.find": "c", "command.comment": label});
    print(label, "command", command.readConcern === undefined ? "absent" : command.readConcern.level);
  }
} finally {
  void d.setProfilingLevel(0);
}
###
const d = db.getSiblingDB("__DB__");
const external = d.getSiblingDB("$external");
try {
  external.auth({user: "nobody", pwd: "invalid"});
  print("external SCRAM accepted");
} catch (error) {
  print("external SCRAM", error.name, error.code, error.codeName);
}
for (const [label, attempt] of [
  ["missing password", () => d.auth({user: "nobody"})],
  ["empty password", () => d.auth("nobody", "")],
  ["external password", () => external.createUser({
    user: "parity-invalid-external", pwd: "invalid", roles: [],
  })],
  ["external null password", () => external.createUser({
    user: "parity-invalid-external", pwd: null, roles: [],
  })],
  ["X509 auth password", () => external.auth({user: "nobody", pwd: "invalid", mechanism: "MONGODB-X509"})],
  ["X509 source", () => d.auth({user: "nobody", mechanism: "MONGODB-X509"})],
  ["bad mechanism", () => d.auth({user: "nobody", pwd: "invalid", mechanism: "BOGUS"})],
]) {
  try {
    print(label, attempt());
  } catch (error) {
    print(label, error.name, error.code, error.message);
  }
}
###
const d = db.getSiblingDB("__DB__");
d.createUser({user: "reader", pwd: "test-reader", roles: ["read"], mechanisms: ["SCRAM-SHA-256"]});
for (const [label, mechanism, pwd] of [
  ["mechanism mismatch", "SCRAM-SHA-1", "test-reader"],
  ["incorrect password", "SCRAM-SHA-256", "incorrect"],
]) {
  try {
    d.auth({user: "reader", pwd, mechanism});
    print(label, "accepted");
  } catch (error) {
    print(label, error.name, error.code, error.codeName, error.errorResponse?.code, error.message);
  }
}
print("original connection", d.runCommand({connectionStatus: 1}).authInfo.authenticatedUsers.map(user => user.db));
###
const d = db.getSiblingDB("__DB__");
d.createUser({user: "reader", pwd: "test-reader", roles: ["read"]});
d.c.insertOne({_id: 1});
d.auth("reader", "test-reader");
print("logout on another database", d.getSiblingDB("admin").logout().ok);
print("still authenticated", d.c.findOne());
print("first logout", d.logout().ok);
try {
  print("read after logout", d.c.findOne());
} catch (error) {
  print("read after logout", error.name, error.code);
}
try {
  print("second logout", d.logout().ok);
} catch (error) {
  print("second logout", error.name, error.code);
}
###
for (const method of ["getPrevError", "resetError", "eval"]) {
  try {
    db[method]();
    print(method, "accepted");
  } catch (error) {
    print(method, error.name, error.message);
  }
}
###
const d = db.getSiblingDB("__DB__");
d.c.insertOne({_id: 1});
const listed = db.getMongo().show("dbs").value.find(item => item.name === "__DB__");
print(typeof listed?.sizeOnDisk, listed?.sizeOnDisk?.constructor.name);
###
try {
  rs.reconfigForPSASet("1", {members: []});
  print("accepted");
} catch (error) {
  print(error.name, error.code, error.message);
}
