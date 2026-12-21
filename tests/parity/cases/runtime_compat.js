for (const [label, invoke] of [
  ["valid", () => atob(" Zg==\t\n")],
  ["unpadded", () => atob("Zg")],
  ["url alphabet", () => atob("_A==")],
  ["too much padding", () => atob("AAA===")],
  ["short", () => atob("A")],
  ["missing", () => btoa()],
  ["non-Latin-1", () => btoa("✓")],
]) {
  try {
    print(label, invoke());
  } catch (error) {
    print(label, error.name, error.code);
  }
}
###
(async () => {
  const timeout = setTimeout(() => {}, 10000);
  const immediate = setImmediate(() => {});
  print(typeof timeout, timeout.hasRef(), timeout.unref() === timeout, timeout.hasRef());
  print(timeout.ref() === timeout, timeout.hasRef(), typeof timeout.refresh, typeof immediate.refresh, typeof immediate.hasRef);
  clearTimeout(+timeout);
  clearImmediate(immediate);
  let cancelled = false;
  const handle = setTimeout(() => { cancelled = true; }, 5);
  clearTimeout(handle);
  await new Promise(resolve => setTimeout(resolve, 10));
  print("cancelled callback ran", cancelled);
  print(typeof ISODate.prototype, ISODate.prototype.constructor === ISODate);
})();
###
const number = 1234567.891;
print(number.toLocaleString("de-DE"));
print(number.toLocaleString("fr-FR"));
print(new Intl.NumberFormat("de-DE", {minimumFractionDigits: 2}).format(12.5));
print(new Intl.DateTimeFormat("fr-FR", {timeZone: "UTC", year: "numeric", month: "2-digit", day: "2-digit"})
  .format(new Date("2020-01-02T00:00:00Z")));
