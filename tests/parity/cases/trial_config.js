// parity: serial
for (const value of [0, NaN, undefined]) {
  try {
    config.set("inspectDepth", value);
    print(String(value), String(config.get("inspectDepth")));
  } catch (error) {
    print(String(value), error.name, error.code);
  } finally {
    config.reset("inspectDepth");
  }
}
void 0;
