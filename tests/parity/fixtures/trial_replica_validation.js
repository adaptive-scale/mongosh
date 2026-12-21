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
  ["freeze", () => rs.freeze("5")],
]) {
  try {
    attempt();
    print(label, "accepted");
  } catch (error) {
    print(label, error.name, error.code, error.message);
  }
}
