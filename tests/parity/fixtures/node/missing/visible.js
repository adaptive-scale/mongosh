module.exports = ["print", "ObjectId", "config", "Buffer", "process"].map(name => `${name} ${typeof globalThis[name]}`);
