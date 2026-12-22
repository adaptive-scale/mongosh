#!/usr/bin/env bash
# Qualify the shell against a fresh authenticated replica set for each version.
set -euo pipefail

directory=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
shell=${MONGOSH:-"$directory/../../target/debug/mongo-sh"}
client_image=${MONGO_COMPAT_CLIENT_IMAGE:-}
bind=${MONGO_COMPAT_BIND:-10.77.0.1}
port=${MONGO_COMPAT_PORT:-3466}
containers=()
cleanup() {
    if (( ${#containers[@]} != 0 )); then
        docker rm -f "${containers[@]}" >/dev/null 2>&1 || true
    fi
}
trap cleanup EXIT

run_shell() {
    if [[ -n $client_image ]]; then
        timeout 30 docker run --rm --network host \
            -v "$directory:$directory:ro" "$client_image" "$@"
    else
        timeout 30 "$shell" "$@"
    fi
}

if (( $# == 0 )); then
    set -- mongo:3.6.23 mongo:4.0.28 mongo:4.2 mongo:4.4 mongo:8.0.40
fi

for image in "$@"; do
    name="mongo-sh-compat-$$-${#containers[@]}"
    docker run --rm -d --name "$name" -p "$bind:$port:27017" --entrypoint bash "$image" -ec '
        umask 077
        printf "%s\n" "DisposablereplicasetkeyforShellCompatibilityFixture0123456789" > /tmp/compat-rs.key
        chown mongodb /tmp/compat-rs.key
        exec docker-entrypoint.sh mongod --replSet rs0 --keyFile /tmp/compat-rs.key --bind_ip_all --oplogSize 64
    ' >/dev/null
    containers+=("$name")

    # The legacy MongoDB images ship the native shell. Modern images can
    # bootstrap with the same executable being qualified on the host.
    bootstrap_shell=mongo
    if ! docker exec "$name" sh -c 'command -v mongo' >/dev/null; then
        bootstrap_shell=/tmp/mongo-sh-bootstrap
        if [[ -z $client_image ]]; then
            docker cp -L "$shell" "$name:$bootstrap_shell"
        fi
    fi
    bootstrap() {
        local uri='mongodb://127.0.0.1:27017/?directConnection=true&serverSelectionTimeoutMS=1000'
        if [[ $bootstrap_shell != mongo && -n $client_image ]]; then
            timeout 10 docker run --rm --network "container:$name" "$client_image" "$uri" --quiet --norc --eval "$1"
        else
            docker exec "$name" timeout 10 "$bootstrap_shell" "$uri" --quiet --norc --eval "$1"
        fi
    }

    for attempt in {1..20}; do
        if bootstrap 'if (db.runCommand({ping: 1}).ok !== 1) quit(1)' >/dev/null 2>&1; then
            break
        fi
        if (( attempt == 20 )); then
            echo "Could not start $image" >&2
            docker logs --tail 20 "$name" >&2
            exit 1
        fi
        sleep 1
    done
    bootstrap '
        var result = db.adminCommand({
            replSetInitiate: {_id: "rs0", members: [{_id: 0, host: "127.0.0.1:27017"}]}
        });
        if (result.ok !== 1) throw Error(JSON.stringify(result));
        for (var attempt = 0; !db.adminCommand({isMaster: 1}).ismaster; attempt++) {
            if (attempt === 100) throw Error("Replica set did not elect a primary");
            sleep(100);
        }
        db.getSiblingDB("admin").createUser({
            user: "fixtureAdmin", pwd: "fixture-password", roles: ["root"]
        });
    ' >/dev/null

    uri="mongodb://$bind:$port/shell_compat?directConnection=true&serverSelectionTimeoutMS=2000"
    if run_shell "$uri" --quiet --norc --eval 'db.adminCommand({listDatabases: 1})' >/dev/null 2>&1; then
        echo "$image accepted a database listing without credentials" >&2
        exit 1
    fi
    if run_shell "$uri" --quiet --norc -u fixtureAdmin -p wrong-password --authenticationDatabase admin \
        --eval 'db.adminCommand({listDatabases: 1})' >/dev/null 2>&1; then
        echo "$image accepted the wrong password" >&2
        exit 1
    fi
    credentials=(-u fixtureAdmin -p fixture-password --authenticationDatabase admin)
    run_shell "$uri&readConcernLevel=majority" --quiet --norc "${credentials[@]}" \
        --eval 'if (!db.getMongo().getDBNames().includes("admin")) quit(1)'
    run_shell "$uri" --quiet --norc "${credentials[@]}" --file "$directory/legacy.js"
    docker rm -f "$name" >/dev/null
done
