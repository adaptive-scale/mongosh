const result = db.hello();
print("hello", result.isWritablePrimary);
print("db.isMaster", String(db.isMaster().isWritablePrimary));
print("rs.isMaster", String(rs.isMaster().isWritablePrimary));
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
for (const [label, attempt] of [
  ["missing password", () => d.auth({user: "nobody"})],
  ["bad mechanism", () => d.auth({user: "nobody", pwd: "invalid", mechanism: "BOGUS"})],
  ["external password", () => d.getSiblingDB("$external").createUser({
    user: "parity-invalid-external", pwd: "invalid", roles: [],
  })],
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
try {
  d.auth({user: "reader", pwd: "test-reader", mechanism: "SCRAM-SHA-1"});
  print("accepted");
} catch (error) {
  print(error.name, String(error.code), String(error.codeName));
}
print("original connection", db.getSiblingDB("admin").runCommand({ping: 1}).ok);
###
try {
  const d = db.getSiblingDB("__DB__");
  d.createUser({user: "reader", pwd: "test-reader", roles: ["read"]});
  d.auth("reader", "test-reader");
  print("first logout", d.logout().ok);
  print("second logout", d.logout().ok);
} catch (error) {
  print(error.name, String(error.code));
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
