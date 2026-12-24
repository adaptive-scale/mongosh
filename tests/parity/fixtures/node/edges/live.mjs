import Counter, { count, increment } from "./counter.mjs";
import * as all from "./counter.mjs";
import both, { kind } from "both";
import { createRequire } from "module";
const before = count;
increment();
export default { before, after: count, live: all.count, name: Counter.name, both, kind, required: createRequire(import.meta.url)("both").kind, dirname: import.meta.dirname === process.cwd(), resolved: import.meta.resolve("./counter.mjs").endsWith("/counter.mjs"), frozen: Object.isSealed(all), tag: String(all) };
export { count as renamed } from "./counter.mjs";
export * from "./counter.mjs";
