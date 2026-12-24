const info = db.getReplicationInfo(); [info.tFirst, info.tLast, info.now].map(text => / \(.+\)$/.test(text))
###
rs.printReplicationInfo().value['log length start to end'].replace(/[\d.]+/g, 'N')
