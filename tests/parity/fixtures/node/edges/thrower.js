function fail() { throw new TypeError("deep"); } module.exports = () => fail();
