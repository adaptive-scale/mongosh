#!/bin/bash
# Start one kind of MongoDB deployment. Runs inside a container of the official
# mongo image and returns once the deployment accepts logins; see deployment.py.
#
# Usage: deployment.sh replica|enterprise|failpoint|standalone|sharded <port>
#        deployment.sh secondary <primary port> <secondary port>
set -euo pipefail

kind=$1 port=$2
cd /tmp
(umask 377 && openssl rand -base64 756 > keyfile)

create_admin='db.getSiblingDB("admin").createUser({user: "admin", pwd: "password", roles: ["root"]});'

# server <name> <port> <mongod options...>
server() {
    local name=$1 port=$2
    shift 2
    mkdir "$name"
    mongod --dbpath "/tmp/$name" --port "$port" --bind_ip_all --wiredTigerCacheSizeGB 0.5 \
        --fork --logpath "/tmp/$name.log" "$@" > /dev/null
}

# run <port> <script>
run() { mongosh --quiet --norc --port "$1" --eval "$2" > /dev/null; }

# initiate <set name> <port> <members> [script to run on the primary]
initiate() {
    run "$2" "rs.initiate({_id: '$1', members: [$3]}); while (!db.hello().isWritablePrimary) sleep(50); ${4:-}"
}

case "$kind" in
    replica|enterprise)
        server data "$port" --replSet rs0 --keyFile keyfile
        initiate rs0 "$port" "{_id: 0, host: 'localhost:$port'}" "$create_admin"
        ;;
    failpoint) # The cases also connect without credentials, so this one has no access control.
        server data "$port" --replSet rs0 --setParameter enableTestCommands=1
        initiate rs0 "$port" "{_id: 0, host: 'localhost:$port'}" "$create_admin"
        ;;
    standalone)
        server data "$port" --auth
        run "$port" "$create_admin"
        ;;
    secondary)
        secondary=$3
        server primary "$port" --replSet rs0 --keyFile keyfile
        server secondary "$secondary" --replSet rs0 --keyFile keyfile
        initiate rs0 "$port" \
            "{_id: 0, host: '127.0.0.1:$port'}, {_id: 1, host: '127.0.0.1:$secondary', priority: 0}" "$create_admin"
        ;;
    sharded)
        server config 27101 --configsvr --replSet config --keyFile keyfile
        server shard1 27102 --shardsvr --replSet shard1 --keyFile keyfile
        server shard2 27103 --shardsvr --replSet shard2 --keyFile keyfile
        initiate config 27101 "{_id: 0, host: '127.0.0.1:27101'}" &
        initiate shard1 27102 "{_id: 0, host: '127.0.0.1:27102'}" &
        initiate shard2 27103 "{_id: 0, host: '127.0.0.1:27103'}" &
        for job in $(jobs -p); do wait "$job"; done
        mongos --configdb config/127.0.0.1:27101 --port "$port" --bind_ip_all --keyFile keyfile \
            --fork --logpath /tmp/mongos.log > /dev/null
        run "$port" "$create_admin db.getSiblingDB('admin').auth('admin', 'password');
            sh.addShard('shard1/127.0.0.1:27102'); sh.addShard('shard2/127.0.0.1:27103');"
        ;;
    *)
        echo "Unknown deployment: $kind" >&2
        exit 2
        ;;
esac
