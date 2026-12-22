// parity: serial
if (db.hello().msg !== "isdbgrid") throw new Error("This case requires mongos");
sh.enableSharding("__DB__"); sh.shardCollection("__DB__.c", {a: 1});
const shown = label => { const entry = sh.status().value.databases.find(entry => entry.database._id === "__DB__").collections["__DB__.c"]; print(label, Object.keys(entry).slice(0, 5), entry.balancing, entry.allowMigrations); };
shown("default");
sh.disableMigrations("__DB__.c"); shown("migrations off");
sh.enableMigrations("__DB__.c"); shown("migrations on");
sh.disableBalancing("__DB__.c"); shown("balancing off");
db.getSiblingDB("__DB__").dropDatabase();
