// parity: serial
config.set("inspectDepth", 0);
try {
  print({top: {value: 1}, list: [1, 2]});
  console.dir({top: {value: 1}}, {depth: 0});
} finally {
  config.reset("inspectDepth");
}
void 0;
###
const inner = new Proxy([1, 2], {ownKeys() { throw new Error("trap"); }});
print({inner});
console.debug("%s %d %j %%", "value", "3", {a: 1});
