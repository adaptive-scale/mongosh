// parity: nodb
print(config.get('oidcRedirectURI'), config.get('oidcTrustedEndpoints'), config.get('browser'));
print(config.set('oidcRedirectURI', 'http://localhost:0/'), config.set('oidcRedirectURI', 'nothing'));
print(config.set('oidcTrustedEndpoints', ['a.example.com']), config.set('oidcTrustedEndpoints', 'a'), config.set('oidcTrustedEndpoints', [1]));
print(config.get('oidcTrustedEndpoints'));
print(config.set('browser', false), config.set('browser', 'firefox'), config.set('browser', true), config.set('browser', 1));
for (const name of ['oidcRedirectURI', 'oidcTrustedEndpoints', 'browser']) print(config.reset(name), config.get(name));
