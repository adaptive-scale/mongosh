#!/usr/bin/env bash
# Check that mongodb+srv connections close promptly, using a local DNS server.
set -euo pipefail

directory=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
shell=$(realpath "${MONGOSH:-"$directory/../../target/debug/mongo-sh"}")
image=${SRV_MONGO_IMAGE:-mongo:8.0}
client_image=${SRV_CLIENT_IMAGE:-python:3.13-slim-trixie}
name="mongo-sh-srv-$$"
cleanup() { docker rm -f "$name" "$name-dns" >/dev/null 2>&1 || true; docker network rm "$name" >/dev/null 2>&1 || true; }
trap cleanup EXIT

address_of() { docker inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' "$1"; }
docker network create "$name" >/dev/null
docker run --rm -d --name "$name" --network "$name" \
    -e MONGO_INITDB_ROOT_USERNAME=fixture -e MONGO_INITDB_ROOT_PASSWORD=password "$image" >/dev/null
docker run --rm -d --name "$name-dns" --network "$name" -v "$directory/dns.py:/dns.py:ro" \
    "$client_image" python /dns.py "$(address_of "$name")" >/dev/null
dns=$(address_of "$name-dns")
# The image restarts the server once it has created the user.
for attempt in {1..60}; do
    if docker logs "$name" 2>&1 | grep -q 'init process complete' && docker logs --tail 40 "$name" 2>&1 | grep -q 'Waiting for connections'; then break; fi
    if (( attempt == 60 )); then echo "Could not start $image" >&2; exit 1; fi
    sleep 1
done

results=$(mktemp -d)
# check <name> <expected output> <uri> <script>. Every case must finish well
# within the 60 second SRV rescan interval.
check() {
    local label=$1 expected=$2 uri=$3 script=$4 output status=0 start=$SECONDS
    output=$(timeout 20 docker run --rm --network "$name" --dns "$dns" -v "$shell:/mongo-sh:ro" \
        "$client_image" /mongo-sh "$uri" --quiet --norc --eval "$script" 2>&1) || status=$?
    if (( status == 124 || SECONDS - start > 15 )) || [[ $output != *"$expected"* ]]; then
        echo "FAIL $label (exit $status, $((SECONDS - start))s): $output" | tee "$results/$label"
    else
        echo "PASS $label"
    fi
}
one='one.example.test/?tls=false'
unreachable='mongodb+srv://many.example.test/?tls=false&replicaSet=missing&serverSelectionTimeoutMS=1000'
login='try { db.getSiblingDB("admin").auth("fixture", "SECRET"); print("logged in"); } catch (error) { print(error.message); }'
check exit '1' "mongodb+srv://$one" 'db.adminCommand({ping: 1}).ok' &
check close 'closed' "mongodb+srv://$one" 'db.getMongo().close(); print("closed")' &
check wrong-password 'Authentication failed' "mongodb+srv://fixture:wrong@$one" '1' &
check unreachable 'ECONNREFUSED' "$unreachable" '1' &
check auth 'logged in' "mongodb+srv://$one" "${login/SECRET/password}" &
check failed-auth 'Authentication failed' "mongodb+srv://$one" "${login/SECRET/wrong}" &
wait
[[ -z $(ls -A "$results") ]]
