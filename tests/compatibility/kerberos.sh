#!/usr/bin/env bash
set -euo pipefail

directory=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
image=${1:-mongo-sh:kerberos-test}
enterprise=${MONGO_KERBEROS_SERVER_IMAGE:-mongo-sh-compat-enterprise:8.0}
docker image inspect "$image" >/dev/null
docker image inspect "$enterprise" >/dev/null 2>&1 ||
    docker build -f "$directory/kerberos-server.Dockerfile" -t "$enterprise" "$directory" >/dev/null
network="mongo-sh-kerberos-$$"
kdc="$network-kdc"
mongod="$network-server"
test_root=$(mktemp -d /tmp/mongo-sh-kerberos.XXXXXXXXXX)
cleanup() {
    if [ "$?" -ne 0 ]; then
        docker logs "$mongod" 2>&1 | grep -Ei 'sasl|kerberos|GSSAPI|Failed to authenticate' | tail -15 || true
    fi
    docker rm -f "$mongod" "$kdc" >/dev/null 2>&1 || true
    docker network rm "$network" >/dev/null 2>&1 || true
    rm -rf "$test_root"
}
trap cleanup EXIT

cat > "$test_root/krb5.conf" <<'CONFIG'
[libdefaults]
    default_realm = FIXTURE.MONGO.TEST
    dns_lookup_kdc = false
    dns_lookup_realm = false
    rdns = false
    dns_canonicalize_hostname = false
[realms]
    FIXTURE.MONGO.TEST = {
        kdc = kerberos-kdc:88
    }
[domain_realm]
    .kerberos.test = FIXTURE.MONGO.TEST
CONFIG
docker network create "$network" >/dev/null
docker run --rm -d --name "$kdc" --network "$network" --network-alias kerberos-kdc \
    -v "$test_root:/fixture" -e KRB5_CONFIG=/fixture/krb5.conf alpine:3.25 sh -ec '
        apk add --quiet --no-cache krb5-server krb5
        mkdir -p /var/lib/krb5kdc
        kdb5_util create -r FIXTURE.MONGO.TEST -s -P disposable-test-realm
        kadmin.local -q "addprinc -randkey mongodb/mongo.kerberos.test"
        kadmin.local -q "addprinc -randkey catalog-reader"
        kadmin.local -q "ktadd -k /fixture/server.keytab mongodb/mongo.kerberos.test"
        kadmin.local -q "ktadd -k /fixture/client.keytab catalog-reader"
        chmod 644 /fixture/client.keytab
        exec krb5kdc -n
    ' >/dev/null
for attempt in {1..45}; do
    if [[ -s $test_root/client.keytab ]] && docker exec "$kdc" pidof krb5kdc >/dev/null 2>&1; then
        break
    fi
    if (( attempt == 45 )); then docker logs "$kdc"; exit 1; fi
    sleep 1
done

docker run --rm -d --name "$mongod" --network "$network" --network-alias mongo.kerberos.test \
    --hostname mongo.kerberos.test --entrypoint mongod --user 0:0 \
    -v "$test_root/krb5.conf:/etc/krb5.conf:ro" \
    -v "$test_root/server.keytab:/etc/mongodb.keytab:ro" \
    -e KRB5_KTNAME=/etc/mongodb.keytab "$enterprise" --bind_ip_all --auth \
    --setParameter authenticationMechanisms=SCRAM-SHA-256,GSSAPI \
    --setParameter saslHostName=mongo.kerberos.test >/dev/null

bootstrap() {
    timeout 25 docker run --rm --network "container:$mongod" "$image" "$@"
}
internal='mongodb://127.0.0.1:27017/?serverSelectionTimeoutMS=500'
for attempt in {1..30}; do
    if bootstrap "$internal" --quiet --norc \
        --eval 'if (db.runCommand({ping:1}).ok !== 1) quit(1)' >/dev/null 2>&1; then
        break
    fi
    if (( attempt == 30 )); then docker logs --tail 20 "$mongod"; exit 1; fi
    sleep 1
done
bootstrap "$internal" --quiet --norc --eval '
    db.getSiblingDB("admin").createUser({user:"fixtureAdmin",pwd:"fixture-password",roles:["root"]});
'
bootstrap "$internal" --quiet --norc -u fixtureAdmin -p fixture-password --authenticationDatabase admin --eval '
    db.getSiblingDB("$external").createUser({user:"catalog-reader@FIXTURE.MONGO.TEST",roles:[{role:"read",db:"app"}]});
    db.getSiblingDB("app").getCollection("entries").insertOne({auth:"gssapi"});
'

query='if (db.entries.findOne().auth !== "gssapi") quit(1); print("Kerberos-authenticated read passed")'
docker run --rm --network "$network" -v "$test_root/krb5.conf:/etc/krb5.conf:ro" \
    -v "$test_root/client.keytab:/tmp/fixture.keytab:ro" -e KRB5CCNAME=FILE:/tmp/fixture.ccache \
    --entrypoint sh "$image" -ec '
        test "$(id -u)" = 65532
        uri="mongodb://catalog-reader%40FIXTURE.MONGO.TEST@mongo.kerberos.test:27017/app?authMechanism=GSSAPI&authSource=%24external&serverSelectionTimeoutMS=1000"
        if mongosh "$uri" --quiet --norc --eval "$1" >/tmp/negative 2>&1; then
            echo "GSSAPI unexpectedly authenticated without a ticket" >&2
            exit 1
        fi
        kinit -kt /tmp/fixture.keytab catalog-reader@FIXTURE.MONGO.TEST
        mongosh "$uri" --quiet --norc --eval "$1"
    ' sh "$query"
