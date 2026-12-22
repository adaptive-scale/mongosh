// Confirm this connection cannot issue admin commands before passing malformed
// input to replica-set methods that can change the primary.
let requiresAuth = false;
try {
  db.adminCommand({listDatabases: 1});
} catch (error) {
  requiresAuth = error.code === 13;
}
if (!requiresAuth) throw new Error("Replica-set validation requires authorization");

for (const [label, attempt] of [
  ["stepDown", () => rs.stepDown("bad seconds")],
  ["stepDown catch-up", () => rs.stepDown(undefined, "bad period")],
  ["stepDown null", () => rs.stepDown(null)],
  ["freeze", () => rs.freeze("5")],
  ["freeze missing", () => rs.freeze()],
  ["freeze wrapped number", () => rs.freeze(NumberInt(5))],
  ["reconfigForPSASet config", () => rs.reconfigForPSASet(0, "bad config")],
  ["reconfigForPSASet missing config", () => rs.reconfigForPSASet(0)],
  ["reconfigForPSASet null config", () => rs.reconfigForPSASet(0, null)],
  ["reconfigForPSASet options", () => rs.reconfigForPSASet(0, {members: []}, "bad options")],
]) {
  try {
    attempt();
    print(label, "accepted");
  } catch (error) {
    print(label, error.name, String(error.code), error.message);
  }
}
