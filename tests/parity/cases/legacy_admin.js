const result = db.currentOp({$truncateOps: true, "command.aggregate": 1});
const op = result.inprog.find(op => op.command?.pipeline?.[1]?.$match?.["command.aggregate"] === 1);
print(result.ok, op.command.pipeline[0].$currentOp.truncateOps, Object.keys(op.command.pipeline[1].$match));
for (const options of [{$truncateOps: false}, {$all: true, $truncateOps: "unused"}, 17]) {
  const result = db.currentOp(options);
  print(result.ok, Array.isArray(result.inprog));
}
try {
  db.currentOp(null);
} catch (error) {
  print(error.name, error.message);
}
void 0;
###
print("simple", db.getLastError(2, 10) === null);
const error = db.getLastErrorObj(2, 10, true);
print(error.name, error.constructor.name, error.code, error.codeName, error.ok);
print(error.message === error.errmsg, error.errorResponse.code === error.code, "$clusterTime" in error,
  "operationTime" in error);
