const t = (m, ...a) => { try { sh[m](...a); print(m, 'no error') } catch (e) { print(m, e.name, e.message) } }; for (const m of ['abortReshardCollection', 'balancerCollectionStatus', 'commitReshardCollection', 'disableBalancing', 'enableBalancing', 'disableAutoMerger', 'enableAutoMerger', 'abortMoveCollection']) t(m, 5)
###
const t = (m, ...a) => { try { sh[m](...a); print(m, 'no error') } catch (e) { print(m, e.name, e.message) } }; for (const m of ['addShardToZone', 'moveCollection', 'removeShardFromZone', 'removeShardTag', 'unshardCollection']) { t(m, null); t(m, 'a.b', 5) } t('unshardCollection', 'a.b')
###
const t = (m, ...a) => { try { sh[m](...a); print(m, 'no error') } catch (e) { print(m, e.name, e.message) } }; for (const m of ['addTagRange', 'removeRangeFromZone', 'removeTagRange', 'splitFind', 'updateZoneKeyRange']) { t(m, 5); t(m, 'a.b', 5); t(m, 'a.b', {}, 5) }
###
const t = (m, ...a) => { try { sh[m](...a); print(m, 'no error') } catch (e) { print(m, e.name, e.message) } }; t('listShards', 5); t('startBalancer', 'x'); t('stopBalancer', 'x')
###
for (const v of [5, null, []]) try { rs.syncFrom(v); print('no error') } catch (e) { print(e.name, e.message) } try { rs.add(null) } catch (e) { print(e.name) }
