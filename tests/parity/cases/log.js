// parity: nodb
const fs = require('fs');
const own = () => fs.readFileSync(log.getPath(), 'utf8').trim().split('\n').map(line => JSON.parse(line)).filter(({ ctx }) => ctx === 'custom-log');
log.info('one'); log.warn('two', { a: 1 }); log.error('three', [1]); log.fatal('four', 'text'); log.debug('five', null, 3);
sleep(300);
for (const { s, c, id, msg, attr } of own()) print(s, c, JSON.stringify(id), msg, JSON.stringify(attr));
###
print(typeof log.getPath(), log.getPath().endsWith('_log'), Object.keys(log).length);
print(Object.getOwnPropertyNames(Object.getPrototypeOf(log)).filter(name => !name.startsWith('_')).sort().join());
