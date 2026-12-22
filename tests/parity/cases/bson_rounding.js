for (const input of [
  "1.23456789012345678901234567890123450",
  "1.23456789012345678901234567890123451",
  "-1.23456789012345678901234567890123550",
  "+58126958045978995541512160319107797.14e6100",
  "+400139281947907683849211032037241238068005281.57e-9",
  "023797.0e-6182",
  "9.9999999999999999999999999999999999e6144",
  "1e6145", "-6e-6177", "-0e-99999", "1e+",
]) {
  try {
    print(input, Decimal128.fromStringWithRounding(input).toString());
  } catch (error) {
    print(input, error.name, error.message);
  }
}
###
for (const rx of [/a/u, /a/s, /a/yg]) {
  try {
    print(EJSON.stringify(rx));
  } catch (error) {
    print(error.name, error.message);
  }
}
const c = db.getSiblingDB("__DB__").c;
c.insertOne({_id: 1, regex: new BSONRegExp("a.b", "su")});
const {regex} = c.findOne({_id: 1});
print(Object.prototype.toString.call(regex), regex.flags);
