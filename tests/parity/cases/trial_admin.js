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
const mongo = db.getMongo();
mongo.setWriteConcern({w: "majority", j: true});
for (const update of [{wtimeout: 100}, {}]) {
  mongo.setWriteConcern(update);
  const updated = mongo.getWriteConcern();
  print(updated.w, updated.j, updated.wtimeout);
}
###
const mongo = db.getMongo();
mongo.setReadConcern("majority");
print("before", String(mongo.getReadConcern()));
mongo.setReadConcern(null);
print("after", String(mongo.getReadConcern()));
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
