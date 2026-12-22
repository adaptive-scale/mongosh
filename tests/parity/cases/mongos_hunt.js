sh.shardCollection('__DB__.c', 5)
###
sh.shardCollection('__DB__.c', { a: 1 }, 5)
###
sh.shardCollection('__DB__.c', { a: 1 }, true, 5).ok
###
sh.setBalancerState(5).ok
