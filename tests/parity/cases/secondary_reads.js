const hello = db.adminCommand({ hello: 1 });
const host = [...(hello.hosts ?? []), ...(hello.passives ?? [])].find(name => name !== hello.primary);
const [, query = ''] = db.getMongo().getURI().split('?');
const options = query.split('&').filter(option => option && !/^(?:replicaSet|directConnection)=/i.test(option));
const login = db.getMongo().getURI().match(/\/\/(.*@)?/)[1] ?? '';
const secondary = new Mongo(`mongodb://${login}${host}/?${[...options, 'directConnection=true'].join('&')}`);
try {
  secondary.getDB('__DB__').c.bulkWrite([{ insertOne: { document: { _id: 1 } } }]);
} catch (error) {
  print(error.name, error.message);
}
