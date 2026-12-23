#!/bin/bash
# Parity suite: checks that mongo-sh prints exactly what the reference mongosh
# prints for every snippet in tests/parity/cases.
#
# cases/<name>.js holds snippets separated by lines containing only "###".
# Every snippet runs in its own process as `--quiet --eval <snippet>`; stdout,
# stderr and the exit code are compared. Inside a snippet, __DB__ expands to a
# database name unique to that snippet.
#
# cases/<name>.repl is an interactive session: the whole file is piped to the
# shell's stdin and the complete transcript is compared.
#
# cases/<name>.cli holds whole command lines, one per snippet, written as
# shell words. Placeholders: __CONN__ (address and credentials), __AUTH__
# (credentials only), __PORT__ (server port), __FIX__ (the fixtures directory).
#
# Usage:
#   parity.sh [case ...]            compare mongo-sh with the recorded output
#   parity.sh --record [case ...]   re-record expected/ from the real mongosh
#   parity.sh --show case:N         print both outputs for one snippet
#   python3 tests/parity/terminal.py [shell-binary]   run interactive PTY checks
#
# A first line "// parity: nodb" runs the snippets of a .js or .repl case
# without a server; "// parity: nodb cwd=DIR" also starts the shell in
# fixtures/DIR, with NODE_PATH set to its sibling directory "node-path".
#
# Select mongos_*, secondary_*, standalone_* and enterprise_* cases explicitly
# against a disposable sharded cluster, multi-member replica set, standalone
# server, or replica set of MongoDB Enterprise.
# Point PARITY_URI (and PARITY_CONTAINER when recording) at that deployment.
#
# Environment:
#   MONGO_SH_BIN       mongo-sh binary              (default: target/debug/mongo-sh)
#   PARITY_URI         server to test against       (default: mongodb://127.0.0.1:27717)
#   PARITY_USER/PASS   credentials                  (default: admin / password)
#   PARITY_CONTAINER   container with real mongosh  (default: mongo-sh-parity; --record only)
#   PARITY_REFERENCE   mongosh to record, copied into that container (default: its own)
#   PARITY_JOBS        snippets run in parallel     (default: 8)
#   PARITY_SHOW_KNOWN  print full diffs for known differences when set to 1
#   PARITY_LANE        case group (default: replica and offline)
#   PARITY_SHARD       part of the selected cases to run, such as 2/3
#   PARITY_RESULTS     optional path for versioned JSON results
#   PARITY_FRESH_SERVER  compare against a disposable server, skipping database cleanup
#   PARITY_PROGRESS   show case start times and durations
set -uo pipefail

DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BIN="$(realpath -m "${MONGO_SH_BIN:-${DIR}/../../target/debug/mongo-sh}")"
URI="${PARITY_URI:-mongodb://127.0.0.1:27717}"
USER_NAME="${PARITY_USER:-admin}"
PASSWORD="${PARITY_PASS:-password}"
CONTAINER="${PARITY_CONTAINER:-mongo-sh-parity}"
JOBS="${PARITY_JOBS:-8}"

# Optional structured output for callers that need per-case results.
RESULTS="${PARITY_RESULTS:-}"
LANE="${PARITY_LANE:-default}"

case_topology() {
    case "$1" in
        strict_syntax|declarations|script_files|locale|node_*) echo offline ;;
        failpoint/*) echo failpoint ;;
        mongos_*) echo sharded ;;
        secondary_*) echo secondary ;;
        standalone_*) echo standalone ;;
        enterprise_*) echo enterprise ;;
        *) echo replica ;;
    esac
}

mode=compare
show=""
cases=()
while [ $# -gt 0 ]; do
    case "$1" in
        --record) mode=record ;;
        --show)
            if [[ ! "${2:-}" =~ :[1-9][0-9]*$ ]]; then
                echo "Usage: parity.sh --show case:number" >&2
                exit 2
            fi
            mode=show; show="$2"; shift ;;
        *) cases+=("$1") ;;
    esac
    shift
done
if [ "$mode" = show ]; then cases=("${show%%:*}"); fi
if [ ${#cases[@]} -eq 0 ]; then
    case "$LANE" in
        default|offline|replica|failpoint|sharded|secondary|standalone|enterprise)
            for f in "${DIR}"/cases/*.{js,repl,cli} "${DIR}"/cases/failpoint/*.js; do
                [ -f "$f" ] || continue
                case_name="${f#"${DIR}/cases/"}"
                case_name="${case_name%.*}"
                topology="$(case_topology "$case_name")"
                if [ "$LANE" = "$topology" ] || { [ "$LANE" = default ] && [[ "$topology" = replica || "$topology" = offline ]]; }; then
                    cases+=("$case_name")
                fi
            done ;;
        *) echo "Unknown parity lane: $LANE" >&2; exit 2 ;;
    esac
fi
if [ -n "${PARITY_SHARD:-}" ]; then
    shard=()
    for ((i = ${PARITY_SHARD%/*} - 1; i < ${#cases[@]}; i += ${PARITY_SHARD#*/})); do shard+=("${cases[i]}"); done
    cases=("${shard[@]}")
fi
if [ ${#cases[@]} -eq 0 ]; then echo "No cases selected" >&2; exit 2; fi
needs_server=0
for name in "${cases[@]}"; do
    if [[ ! "$name" =~ ^([[:alnum:]_-]+/)?[[:alnum:]_-][[:alnum:]_.-]*$ ]] ||
        ! { [ -f "$DIR/cases/$name.js" ] || [ -f "$DIR/cases/$name.repl" ] || [ -f "$DIR/cases/$name.cli" ]; }; then
        echo "Unknown parity case: $name" >&2
        exit 2
    fi
    if [ "$(case_topology "$name")" != offline ]; then needs_server=1; fi
done

tmp="$(mktemp -d)" || exit 2
trap 'rm -rf "$tmp"' EXIT
# The settings of the shells that clean up. Every case has its own directory.
home="$tmp/home"
mkdir "$home"

REFERENCE_FIXTURES=/tmp/parity-fixtures
REFERENCE_SHELL=mongosh
PORT="$(printf '%s' "$URI" | sed -E 's/.*:([0-9]+).*/\1/')"

reference() {
    docker exec -i "$CONTAINER" "$REFERENCE_SHELL" --quiet -u "$USER_NAME" -p "$PASSWORD" --authenticationDatabase admin "$@"
}
reference_nodb() {
    docker exec -i -w "$REFERENCE_FIXTURES/$NODB_CWD" -e NODE_PATH="$REFERENCE_FIXTURES/node/node-path" \
        "$CONTAINER" "$REFERENCE_SHELL" --nodb --quiet "$@"
}
candidate_nodb() {
    (cd "${DIR}/fixtures/$NODB_CWD" && HOME="$home" NODE_PATH="${DIR}/fixtures/node/node-path" "$BIN" --nodb --quiet "$@")
}
reference_cli() {
    docker exec -i "$CONTAINER" "$REFERENCE_SHELL" "$@"
}
candidate_cli() {
    HOME="$home" "$BIN" "$@"
}

# Expand the placeholders of a .cli snippet for one of the two shells.
cli_words() {
    local which="$1" text="$2" auth="-u $USER_NAME -p $PASSWORD --authenticationDatabase admin"
    if [ "$which" = reference_cli ]; then
        text="${text//__CONN__/$auth}"
        text="${text//__PORT__/27017}"
        text="${text//__FIX__/$REFERENCE_FIXTURES}"
    else
        text="${text//__CONN__/$URI $auth}"
        text="${text//__PORT__/$PORT}"
        text="${text//__FIX__/${DIR}/fixtures}"
    fi
    printf '%s' "${text//__AUTH__/$auth}"
}
# The candidate gets a private home for each case, so its saved settings and
# history never touch (or depend on) another case or the developer's own.
candidate() {
    HOME="$home" "$BIN" "$URI" --quiet -u "$USER_NAME" -p "$PASSWORD" --authenticationDatabase admin "$@"
}

# Values that legitimately differ between two runs are replaced by markers.
normalize() {
    sed -E \
        -e "s/ObjectId\('[0-9a-f]{24}'\)/ObjectId('<oid>')/g" \
        -e "s/UUID\('[0-9a-f-]{36}'\)/UUID('<uuid>')/g" \
        -e "s/Timestamp\(\{ t: [0-9]+, i: [0-9]+ \}\)/Timestamp(<ts>)/g" \
        -e "s/createFromBase64\('[A-Za-z0-9+\/=]{28}', 0\)/createFromBase64('<hash>', 0)/g" \
        -e "s/keyId: Long\('[0-9]+'\)/keyId: Long('<keyId>')/g" \
        -e "s/ISODate\('20(2[6-9]|[3-9][0-9])-[^']*'\)/ISODate('<now>')/g" \
        -e 's/"\$oid": "[0-9a-f]{24}"/"$oid": "<oid>"/g' \
        -e 's/127\.0\.0\.1:[0-9]+/127.0.0.1:<port>/g' \
        -e "s/$(printf '\r')/<CR>/g" \
        -e "s#${DIR}/fixtures#<fixtures>#g" -e "s#${REFERENCE_FIXTURES}#<fixtures>#g" \
        -e "s/127\.0\.0\.1:(27017|${PORT})/127.0.0.1:<port>/g" \
        -e 's/appName=mongo-?sh\+[0-9.]+/appName=<shell>/g'
}

# Split a case file into $tmp/<case>/<n>.js; echoes the snippet count.
# A .repl session is a single "snippet" holding the whole input.
split_case() {
    local name="$1" file="${DIR}/cases/$1.js" n=0 snippet="" line
    mkdir -p "$tmp/$name"
    if [ -f "${DIR}/cases/$name.repl" ]; then
        sed "s/__DB__/parity_${name}/g" "${DIR}/cases/$name.repl" > "$tmp/$name/1.js"
        echo 1
        return
    fi
    if [ -f "${DIR}/cases/$name.cli" ]; then file="${DIR}/cases/$name.cli"; fi
    flush() {
        if [ -n "${snippet//[[:space:]]/}" ]; then
            n=$((n + 1))
            printf '%s' "${snippet//__DB__/parity_${name}_${n}}" > "$tmp/$name/$n.js"
        fi
        snippet=""
    }
    while IFS= read -r line || [ -n "$line" ]; do
        if [ "$line" = "###" ]; then flush; else snippet+="$line"$'\n'; fi
    done < "$file"
    flush
    echo "$n"
}

# The options in a case file's "// parity:" line.
case_directive() {
    local file
    for file in "${DIR}/cases/$1.js" "${DIR}/cases/$1.repl"; do
        if [ -f "$file" ]; then sed -nE '1s#^// parity: ##p' "$file"; return; fi
    done
}

run_one() {
    local runner="$1" name="$2" i="$3" out="$4" status directive NODB_CWD=. home="$tmp/$2/home"
    mkdir -p "$home"
    directive="$(case_directive "$name")"
    if [[ "$directive" = nodb* ]]; then
        runner="${runner}_nodb"
        if [[ "$directive" = *cwd=* ]]; then NODB_CWD="${directive##*cwd=}"; fi
    fi
    if [ -f "${DIR}/cases/$name.repl" ]; then
        "$runner" > "$out.stdout" 2> "$out.stderr" < "$tmp/$name/$i.js"
        status=$?
    elif [ -f "${DIR}/cases/$name.cli" ]; then
        local words=()
        eval "words=($(cli_words "${runner}_cli" "$(< "$tmp/$name/$i.js")"))"
        "${runner}_cli" "${words[@]}" > "$out.stdout" 2> "$out.stderr" < /dev/null
        status=$?
    else
        local code; code="$(< "$tmp/$name/$i.js")"
        "$runner" --eval "$code" > "$out.stdout" 2> "$out.stderr" < /dev/null
        status=$?
    fi
    {
        cat "$out.stdout"
        if [ -s "$out.stderr" ]; then
            echo "[stderr]"
            if [ "$(head -n 1 "$tmp/$name/$i.js")" = '// parity: async error diagnostic' ]; then
                # The engines generate different stack frames for the same exception.
                sed -nE '/^([[:alnum:]]*Error|UnhandledPromiseRejection): /p; /^[[:space:]]+code: .*ERR_UNHANDLED_REJECTION/p' "$out.stderr"
            else
                cat "$out.stderr"
            fi
        fi
        echo "[exit $status]"
    } | normalize > "$out" || return 2
    rm -f "$out.stdout" "$out.stderr"
}

# A case file whose first line is "// parity: serial" runs one snippet at a
# time, for snippets that change state shared by the whole shell (config).
run_case() {
    local runner="$1" name="$2" count="$3" outdir="$4" i worker jobs="$JOBS"
    if [ -f "${DIR}/cases/$name.js" ] && head -1 "${DIR}/cases/$name.js" | grep -q 'parity: serial'; then jobs=1; fi
    mkdir -p "$outdir" || return 2
    local pids=() pid failed=0
    for ((worker = 1; worker <= jobs && worker <= count; worker++)); do
        (
            for ((i = worker; i <= count; i += jobs)); do
                run_one "$runner" "$name" "$i" "$outdir/$i.txt" || exit 2
            done
        ) &
        pids+=("$!")
    done
    for pid in "${pids[@]}"; do wait "$pid" || failed=1; done
    return "$failed"
}

# Scratch databases, and the users and roles defined in them (those live in
# the admin database and survive dropDatabase).
drop_scratch_databases() {
    "$1" --eval "
        var admin = db.getSiblingDB('admin');
        admin.runCommand({usersInfo: {forAllDBs: true}}).users.filter(u => u.db.startsWith('parity_')).forEach(u => db.getSiblingDB(u.db).dropUser(u.user));
        admin.getCollection('system.roles').find({db: /^parity_/}).toArray().forEach(r => db.getSiblingDB(r.db).dropRole(r.role));
        db.getMongo().getDBNames().filter(n => n.startsWith('parity_')).forEach(n => db.getSiblingDB(n).dropDatabase());
    " > /dev/null 2>&1
}

if [ "$mode" = record ]; then
    # `docker cp` also changes a stopped container, so check this first.
    if [ "$(docker inspect --format '{{.State.Running}}' "$CONTAINER" 2> /dev/null)" != true ]; then
        echo "The container $CONTAINER with the reference mongosh is not running" >&2
        exit 2
    fi
    if [ -n "${PARITY_REFERENCE:-}" ]; then
        REFERENCE_SHELL=/tmp/parity-mongosh
        docker cp "$PARITY_REFERENCE" "$CONTAINER:$REFERENCE_SHELL" > /dev/null || exit 2
    fi
    docker exec --user root "$CONTAINER" rm -rf "$REFERENCE_FIXTURES"
    docker cp "${DIR}/fixtures" "$CONTAINER:$REFERENCE_FIXTURES" > /dev/null
    if [ "$needs_server" = 1 ]; then drop_scratch_databases reference; fi
    for name in "${cases[@]}"; do
        count="$(split_case "$name")" || exit 2
        rm -rf "${DIR}/expected/$name"
        run_case reference "$name" "$count" "${DIR}/expected/$name" || exit 2
        echo "recorded $name ($count snippets)"
    done
    if [ "$needs_server" = 1 ]; then drop_scratch_databases reference; fi
    exit 0
fi

if [ ! -x "$BIN" ]; then
    echo "mongo-sh binary not found at $BIN (build it with: cargo build)" >&2
    exit 2
fi

if [ "$mode" = show ]; then
    name="${show%%:*}"; i="${show##*:}"
    split_case "$name" > /dev/null || exit 2
    if [ ! -f "$tmp/$name/$i.js" ] || [ ! -f "${DIR}/expected/$name/$i.txt" ]; then
        echo "Missing snippet or expected transcript: $show" >&2
        exit 2
    fi
    echo "--- snippet"; cat "$tmp/$name/$i.js"
    echo "--- expected (mongosh)"; cat "${DIR}/expected/$name/$i.txt"
    run_one candidate "$name" "$i" "$tmp/actual.txt" || exit 2
    echo "--- actual (mongo-sh)"; cat "$tmp/actual.txt"
    exit 0
fi

if [ "$needs_server" = 1 ] && [ "${PARITY_FRESH_SERVER:-}" != 1 ]; then drop_scratch_databases candidate; fi
# Snippets listed in known-differences.txt differ from mongosh for a stated
# reason; they are reported but do not fail the run.
declare -A known_cases=()
if [ -f "${DIR}/known-differences.txt" ]; then
    while read -r id reason || [ -n "$id" ]; do
        if [[ "$id" == *:[0-9]* && -n "$reason" ]]; then known_cases["$id"]="$reason"; fi
    done < "${DIR}/known-differences.txt"
fi

# How a transcript ends. The reason of a known difference can state another
# exit status than mongosh has, as in "[exit 0] mongo-sh accepts this".
exit_status() {
    local pattern='^\[exit [0-9]+\]'
    if [[ "${2:-}" =~ $pattern ]]; then echo "${BASH_REMATCH[0]}"; else tail -n 1 "$1" | grep -oE "$pattern\$"; fi
}

result_row() {
    if [ -n "$RESULTS" ]; then
        printf '%s\t%s\t%s\n' "$id" "$1" "$topology" >> "$tmp/rows"
    fi
}

: > "$tmp/rows"
total=0; failed=0; known=0; infrastructure=0; failures=(); stale=()
for name in "${cases[@]}"; do
    started=$SECONDS
    count="$(split_case "$name")" || exit 2
    topology="$(case_topology "$name")"
    if [ -n "${PARITY_SUMMARY:-}${PARITY_PROGRESS:-}" ]; then
        printf '%s: running %s snippets\n' "$name" "$count"
    fi
    if [ "$count" -eq 0 ]; then echo "Empty parity case: $name" >&2; exit 2; fi
    run_case candidate "$name" "$count" "$tmp/actual/$name" || exit 2
    case_failed=0; case_known=0; case_missing=0
    i=0
    while [ "$i" -lt "$count" ]; do
        i=$((i + 1))
        total=$((total + 1))
        id="$name:$i"
        expected="${DIR}/expected/$name/$i.txt"
        actual="$tmp/actual/$name/$i.txt"
        reason="${known_cases[$id]:-}"
        if [ ! -f "$expected" ] || [ ! -f "$actual" ]; then
            echo "Missing transcript for $id" >&2
            infrastructure=$((infrastructure + 1)); case_missing=$((case_missing + 1))
            result_row infrastructure
            continue
        fi
        if cmp -s "$expected" "$actual"; then
            if [ -n "$reason" ]; then stale+=("$id"); fi
            result_row matched
        else
            if [ -n "$reason" ] && [ "$(exit_status "$expected" "$reason")" = "$(exit_status "$actual")" ]; then
                result_row known
                known=$((known + 1)); case_known=$((case_known + 1))
                if [ "${PARITY_SHOW_KNOWN:-}" = 1 ]; then
                    echo "KNOWN $name:$i  $(head -1 "$tmp/$name/$i.js" | cut -c1-110)"
                    diff -u "${DIR}/expected/$name/$i.txt" "$tmp/actual/$name/$i.txt" | sed 's/^/     /'
                fi
                continue
            fi
            result_row unexpected
            failed=$((failed + 1)); case_failed=$((case_failed + 1))
            failures+=("$name:$i")
            if [ -n "${PARITY_FAILURE_DIR:-}" ]; then
                cp "$tmp/actual/$name/$i.txt" "$PARITY_FAILURE_DIR/$name:$i.txt"
            fi
            if [ -z "${PARITY_SUMMARY:-}" ]; then
                echo "FAIL $name:$i  $(head -1 "$tmp/$name/$i.js" | cut -c1-110)"
                diff "${DIR}/expected/$name/$i.txt" "$tmp/actual/$name/$i.txt" | head -"${PARITY_DIFF_LINES:-24}" | sed 's/^/     /'
            fi
        fi
    done
    elapsed=""
    if [ -n "${PARITY_SUMMARY:-}${PARITY_PROGRESS:-}" ]; then elapsed=" in $((SECONDS - started))s"; fi
    echo "$name: $((count - case_failed - case_known - case_missing))/$count match$([ "$case_known" -gt 0 ] && echo " ($case_known known differences)")$elapsed"
done
if [ "$needs_server" = 1 ] && [ "${PARITY_FRESH_SERVER:-}" != 1 ]; then drop_scratch_databases candidate; fi

echo ""
if [ -n "$RESULTS" ]; then
    python3 "${DIR}/results.py" "$RESULTS" "$tmp/rows" "$DIR/expected" "$tmp/actual" || exit 2
fi
if [ "$infrastructure" -gt 0 ]; then
    echo "parity: $infrastructure missing transcripts" >&2
    exit 2
fi
echo "parity: $((total - failed - known))/$total snippets match the reference mongosh, $known known differences, $failed unexpected"
if [ ${#stale[@]} -gt 0 ]; then
    echo "stale entries in known-differences.txt (these match now): ${stale[*]}"
fi
if [ "$failed" -gt 0 ]; then
    echo "differing: ${failures[*]}"
    exit 1
fi
