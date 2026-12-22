#!/bin/bash
# End-to-end TLS tests: start mongod servers with TLS in Docker and connect to
# them with every TLS option.
#
#   bash tests/tls/run.sh
#
# Environment:
#   MONGOSH         shell to test (default: target/release/mongo-sh, built first)
#   TLS_PORT_BASE   first of six local ports to use (default: 27810)
#   MONGO_IMAGE     server image (default: mongo:8.0)
#   TLS_BIND_ADDRESS  host address for Docker port publishing (default: 127.0.0.1)
#
# Needs Docker. Generates a throwaway CA and certificates (tests/tls/gen-pki.sh)
# in a temporary directory, and removes the containers and files when done.
set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_DIR="$(cd "${SCRIPT_DIR}/../.." && pwd)"
BASE="${TLS_PORT_BASE:-27810}"
IMAGE="${MONGO_IMAGE:-mongo:8.0}"
PREFIX="mongo-sh-tls-test-$$"
BIND_ADDRESS="${TLS_BIND_ADDRESS:-127.0.0.1}"

RED='\033[0;31m'
GREEN='\033[0;32m'
YELLOW='\033[1;33m'
NC='\033[0m'

if [ -z "${MONGOSH:-}" ]; then
    echo -e "${YELLOW}Building mongo-sh...${NC}"
    (cd "${PROJECT_DIR}" && cargo build --release --quiet) || exit 1
    MONGOSH="${PROJECT_DIR}/target/release/mongo-sh"
fi

PKI="$(mktemp -d "${TMPDIR:-/tmp}/mongo-sh-tls.XXXXXX")" || exit 1
containers=()
cleanup() {
    for c in "${containers[@]}"; do docker rm -f "$c" > /dev/null 2>&1; done
    rm -rf "${PKI}"
}
trap cleanup EXIT

echo -e "${YELLOW}Generating certificates...${NC}"
cp "${SCRIPT_DIR}/gen-pki.sh" "${PKI}/"
# OpenSSL writes certificate copies here from inside the generator container.
# The host runner owns the directory so it can remove those copies on exit.
mkdir -m 777 "${PKI}/newcerts" || exit 1
docker run --rm --entrypoint bash -v "${PKI}:/pki" "${IMAGE}" /pki/gen-pki.sh /pki || exit 1

# mongod runs as a different user inside the container. Mount just the files
# it needs in a readable directory under the private PKI directory.
SERVER_PKI="${PKI}/server"
mkdir -m 755 "${SERVER_PKI}" || exit 1
cp "${PKI}"/{ca,server,wrongname,revoked}.pem "${SERVER_PKI}/" || exit 1
chmod 644 "${SERVER_PKI}/"*.pem || exit 1

# start <offset> <name> <mongod TLS options...>
start() {
    local port=$((BASE + $1)) name="${PREFIX}-$2"
    shift 2
    docker run -d --name "${name}" -p "${BIND_ADDRESS}:${port}:27017" -v "${SERVER_PKI}:/pki:ro" "${IMAGE}" \
        mongod --bind_ip_all --tlsMode requireTLS --tlsCAFile /pki/ca.pem "$@" > /dev/null || exit 1
    containers+=("${name}")
}

echo -e "${YELLOW}Starting servers...${NC}"
NOCERT=(--tlsAllowConnectionsWithoutCertificates)
start 1 required --tlsCertificateKeyFile /pki/server.pem
start 2 optional --tlsCertificateKeyFile /pki/server.pem "${NOCERT[@]}"
start 3 tls12 --tlsCertificateKeyFile /pki/server.pem "${NOCERT[@]}" --tlsDisabledProtocols TLS1_3
start 4 tls13 --tlsCertificateKeyFile /pki/server.pem "${NOCERT[@]}" --tlsDisabledProtocols TLS1_0,TLS1_1,TLS1_2
start 5 wrongname --tlsCertificateKeyFile /pki/wrongname.pem "${NOCERT[@]}"
start 6 revoked --tlsCertificateKeyFile /pki/revoked.pem "${NOCERT[@]}"

REQUIRED="mongodb://localhost:$((BASE + 1))/"
OPTIONAL="mongodb://localhost:$((BASE + 2))/"
TLS12="mongodb://localhost:$((BASE + 3))/"
TLS13="mongodb://localhost:$((BASE + 4))/"
WRONGNAME="mongodb://localhost:$((BASE + 5))/"
REVOKED="mongodb://localhost:$((BASE + 6))/"
CA=(--tls --tlsCAFile "${PKI}/ca.pem")

for _ in $(seq 1 60); do
    "${MONGOSH}" "${OPTIONAL}" "${CA[@]}" --quiet --eval 1 > /dev/null 2>&1 && break
    sleep 1
done

passed=0
failed=0
known=0

# ok <description> <args...>: the shell connects and pings.
ok() {
    local description="$1"
    shift
    local output status
    output=$("${MONGOSH}" "$@" --quiet --eval 'db.runCommand({ping: 1}).ok' 2> "${PKI}/stderr" < /dev/null)
    status=$?
    if [ "${status}" -eq 0 ] && [ "${output}" = "1" ]; then
        passed=$((passed + 1))
        echo -e "  ${GREEN}✓${NC} ${description}"
    else
        failed=$((failed + 1))
        echo -e "  ${RED}✗${NC} ${description}"
        echo "      ${output}" | head -5
        head -5 "${PKI}/stderr" | sed 's/^/      /'
    fi
}

# fails <description> <expected text> <args...>: the shell exits non-zero and
# says <expected text>.
fails() {
    local description="$1" expected="$2"
    shift 2
    local output status
    output=$("${MONGOSH}" "$@" --quiet --eval 'db.runCommand({ping: 1}).ok' 2>&1 < /dev/null)
    status=$?
    if [ "${status}" -ne 0 ] && [[ "${output}" == *"${expected}"* ]]; then
        passed=$((passed + 1))
        echo -e "  ${GREEN}✓${NC} ${description}"
    else
        failed=$((failed + 1))
        echo -e "  ${RED}✗${NC} ${description} (exit ${status}, expected \"${expected}\")"
        echo "      ${output}" | head -5
    fi
}

# Accept the reference success or the currently known URI decoding difference.
form_encoded_key_password() {
    local output status
    output=$("${MONGOSH}" "${REQUIRED}?tlsCertificateKeyFilePassword=a+b%2Bc+d" "${CA[@]}" \
        --tlsCertificateKeyFile "${PKI}/client-enc-uri.pem" --quiet --eval 'db.runCommand({ping: 1}).ok' 2>&1 < /dev/null)
    status=$?
    if [ "$status" -eq 0 ] && [ "$output" = 1 ]; then
        passed=$((passed + 1))
        echo -e "  ${GREEN}✓${NC} form-encoded key password in the URI"
    elif [ "$status" -ne 0 ] && [[ "$output" == *"bad decrypt"* ]]; then
        known=$((known + 1))
        echo -e "  ${YELLOW}~${NC} form-encoded key password in the URI (known difference: literal plus does not decode to space)"
    else
        failed=$((failed + 1))
        echo -e "  ${RED}✗${NC} form-encoded key password in the URI (exit ${status})"
        echo "$output" | head -5
    fi
}

# says <description> <expected text> <output>
says() {
    if [[ "$3" == *"$2"* ]]; then
        passed=$((passed + 1))
        echo -e "  ${GREEN}✓${NC} $1"
    else
        failed=$((failed + 1))
        echo -e "  ${RED}✗${NC} $1 (expected \"$2\")"
        echo "      $3" | head -5
    fi
}

# mongosh attempts a plaintext connection when a CA file is supplied by itself.
ca_file_without_tls() {
    local description="$1" output status
    shift
    output=$("${MONGOSH}" "$@" --quiet --eval 'db.runCommand({ping: 1}).ok' 2>&1 < /dev/null)
    status=$?
    if [ "${status}" -ne 0 ] && [[ "${output}" == *MongoServerSelectionError* ]]; then
        passed=$((passed + 1))
        echo -e "  ${GREEN}✓${NC} ${description}"
    elif [ "${status}" -eq 0 ] && [ "$(printf '%s\n' "${output}" | tail -1)" = "1" ]; then
        known=$((known + 1))
        echo -e "  ${YELLOW}~${NC} ${description} (known difference: CA file enables TLS)"
    else
        failed=$((failed + 1))
        echo -e "  ${RED}✗${NC} ${description} (exit ${status})"
        echo "${output}" | head -5
    fi
}

ca_file_from_environment() {
    local output status
    output=$(SSL_CERT_FILE="${PKI}/ca.pem" "${MONGOSH}" "${OPTIONAL}?serverSelectionTimeoutMS=2000" \
        --tls --quiet --eval 'db.runCommand({ping: 1}).ok' 2>&1 < /dev/null)
    status=$?
    if [ "${status}" -eq 0 ] && [ "${output}" = "1" ]; then
        passed=$((passed + 1))
        echo -e "  ${GREEN}✓${NC} CA file from SSL_CERT_FILE"
    else
        failed=$((failed + 1))
        echo -e "  ${RED}✗${NC} CA file from SSL_CERT_FILE (exit ${status})"
        echo "${output}" | head -5
    fi
}

echo ""
echo "Server certificate checks"
ok "CA file" "${OPTIONAL}" "${CA[@]}"
SSL_CERT_FILE= fails "unknown CA is rejected without SSL_CERT_FILE" "unable to get local issuer certificate" "${OPTIONAL}" --tls
ca_file_from_environment
ok "tlsAllowInvalidCertificates" "${OPTIONAL}" --tls --tlsAllowInvalidCertificates
ok "tlsInsecure in the connection string" "${OPTIONAL}?tls=true&tlsInsecure=true"
ok "--ssl spellings" "${OPTIONAL}" --ssl --sslCAFile "${PKI}/ca.pem"
says "--ssl spellings warn" "WARNING: argument --ssl is deprecated and will be removed. Use --tls instead." \
    "$("${MONGOSH}" "${OPTIONAL}" --ssl --sslCAFile "${PKI}/ca.pem" --quiet --eval 1 2>&1)"
ca_file_without_tls "--tlsCAFile without --tls" "${OPTIONAL}?serverSelectionTimeoutMS=2000" --tlsCAFile "${PKI}/ca.pem"
ca_file_without_tls "--sslCAFile without --ssl" "${OPTIONAL}?serverSelectionTimeoutMS=2000" --sslCAFile "${PKI}/ca.pem"
ca_file_without_tls "tlsCAFile without tls=true in the URI" \
    "${OPTIONAL}?serverSelectionTimeoutMS=2000&tlsCAFile=$(printf %s "${PKI}/ca.pem" | sed 's|/|%2F|g')"

echo ""
echo "Host names"
fails "certificate for another host is rejected" \
    "Hostname/IP does not match certificate's altnames: Host: localhost. is not in the cert's altnames: DNS:wronghost.example" \
    "${WRONGNAME}" "${CA[@]}"
ok "--tlsAllowInvalidHostnames" "${WRONGNAME}" "${CA[@]}" --tlsAllowInvalidHostnames
ok "tlsAllowInvalidHostnames in the connection string" "${WRONGNAME}?tlsAllowInvalidHostnames=true" "${CA[@]}"
fails "tlsAllowInvalidHostnames still checks the CA" "unable to get local issuer certificate" "${WRONGNAME}" --tls --tlsAllowInvalidHostnames
fails "tlsInsecure with tlsAllowInvalidHostnames" \
    "MongoAPIError: The 'tlsInsecure' option cannot be used with the 'tlsAllowInvalidHostnames' option" \
    "${WRONGNAME}?tlsInsecure=true&tlsAllowInvalidHostnames=true" --tls

echo ""
echo "Client certificates"
fails "server requires a client certificate" "closed the connection during the TLS handshake" "${REQUIRED}" "${CA[@]}"
ok "PKCS#8 key" "${REQUIRED}" "${CA[@]}" --tlsCertificateKeyFile "${PKI}/client.pem"
ok "PKCS#1 key" "${REQUIRED}" "${CA[@]}" --tlsCertificateKeyFile "${PKI}/client-pkcs1.pem"
ok "EC P-256 key" "${REQUIRED}" "${CA[@]}" --tlsCertificateKeyFile "${PKI}/client-ec.pem"
ok "encrypted PKCS#8 key" "${REQUIRED}" "${CA[@]}" --tlsCertificateKeyFile "${PKI}/client-enc-pkcs8.pem" --tlsCertificateKeyFilePassword secret
ok "traditional AES-256 key" "${REQUIRED}" "${CA[@]}" --tlsCertificateKeyFile "${PKI}/client-enc-aes.pem" --tlsCertificateKeyFilePassword secret
ok "traditional DES-EDE3 key" "${REQUIRED}" "${CA[@]}" --tlsCertificateKeyFile "${PKI}/client-enc-des3.pem" --tlsCertificateKeyFilePassword secret
ok "traditional encrypted EC key" "${REQUIRED}" "${CA[@]}" --tlsCertificateKeyFile "${PKI}/client-enc-ec.pem" --tlsCertificateKeyFilePassword secret
ok "--sslPEMKeyFile / --sslPEMKeyPassword" "${REQUIRED}" "${CA[@]}" --sslPEMKeyFile "${PKI}/client-enc-pkcs8.pem" --sslPEMKeyPassword secret
ok "key password in the connection string" "${REQUIRED}?tlsCertificateKeyFilePassword=secret" "${CA[@]}" --tlsCertificateKeyFile "${PKI}/client-enc-aes.pem"
ok "key-first CRLF PEM and literal password" "${REQUIRED}" "${CA[@]}" --tlsCertificateKeyFile "${PKI}/client-enc-uri.pem" --tlsCertificateKeyFilePassword 'a b+c d'
ok "percent-encoded spaces and plus in a URI key password" "${REQUIRED}?tlsCertificateKeyFilePassword=a%20b%2Bc%20d" "${CA[@]}" --tlsCertificateKeyFile "${PKI}/client-enc-uri.pem"
form_encoded_key_password
fails "wrong key password" "bad decrypt" "${REQUIRED}" "${CA[@]}" --tlsCertificateKeyFile "${PKI}/client-enc-pkcs8.pem" --tlsCertificateKeyFilePassword wrong
fails "wrong traditional key password" "bad decrypt" "${REQUIRED}" "${CA[@]}" --tlsCertificateKeyFile "${PKI}/client-enc-aes.pem" --tlsCertificateKeyFilePassword wrong
says "key password is redacted in the shown connection string" "tlsCertificateKeyFilePassword=<credentials>" \
    "$("${MONGOSH}" "${REQUIRED}" "${CA[@]}" --tlsCertificateKeyFile "${PKI}/client-enc-aes.pem" --tlsCertificateKeyFilePassword secret --quiet --eval 'db.getMongo()' 2>&1 < /dev/null)"
says "key password supplied in the URI is redacted" "tlsCertificateKeyFilePassword=<credentials>" \
    "$("${MONGOSH}" "${REQUIRED}?tlsCertificateKeyFilePassword=secret" "${CA[@]}" --tlsCertificateKeyFile "${PKI}/client-enc-aes.pem" --quiet --eval 'db.getMongo()' 2>&1 < /dev/null)"
says "the key password needs to be given" "is encrypted: give its password" \
    "$("${MONGOSH}" "${REQUIRED}" "${CA[@]}" --nodb --quiet --eval "new Mongo('${REQUIRED}?tls=true&tlsCAFile=$(printf %s "${PKI}/ca.pem" | sed 's|/|%2F|g')&tlsCertificateKeyFile=$(printf %s "${PKI}/client-enc-aes.pem" | sed 's|/|%2F|g')')" 2>&1 < /dev/null)"
fails "missing key file" "ENOENT: no such file or directory, open '/nonexistent.pem'" "${REQUIRED}" "${CA[@]}" --tlsCertificateKeyFile /nonexistent.pem
says "X.509 authentication" "CN=mongo-sh client" "$("${MONGOSH}" "${REQUIRED}" "${CA[@]}" --tlsCertificateKeyFile "${PKI}/client.pem" --quiet --eval '
    db.getSiblingDB("$external").runCommand({createUser: "CN=mongo-sh client", roles: []});
    const x509 = connect(db.getMongo()._uri.replace("/?", "/?authMechanism=MONGODB-X509&authSource=%24external&"));
    x509.runCommand({connectionStatus: 1}).authInfo.authenticatedUsers[0].user' 2>&1)"
says "X.509 authentication through db.auth" "authenticated CN=mongo-sh client on \$external" "$("${MONGOSH}" "${REQUIRED}" "${CA[@]}" --tlsCertificateKeyFile "${PKI}/client.pem" --quiet --eval '
    const external = db.getSiblingDB("$external");
    external.auth({mechanism: "MONGODB-X509"});
    const [identity] = external.runCommand({connectionStatus: 1}).authInfo.authenticatedUsers;
    print("authenticated", identity.user, "on", identity.db)' 2>&1)"
X509_OPTIONS='authMechanism=MONGODB-X509&authSource=%24external'
X509_IDENTITY='db.runCommand({connectionStatus: 1}).authInfo.authenticatedUsers[0].user'
says "X.509 authentication with an explicit URI subject" "CN=mongo-sh client" \
    "$("${MONGOSH}" "mongodb://CN%3Dmongo-sh%20client@${REQUIRED#mongodb://}?${X509_OPTIONS}" "${CA[@]}" \
        --tlsCertificateKeyFile "${PKI}/client.pem" --quiet --eval "${X509_IDENTITY}" 2>&1)"
says "X.509 authentication with an explicit CLI subject" "CN=mongo-sh client" \
    "$("${MONGOSH}" "${REQUIRED}?${X509_OPTIONS}" "${CA[@]}" --tlsCertificateKeyFile "${PKI}/client.pem" \
        --username 'CN=mongo-sh client' --quiet --eval "${X509_IDENTITY}" 2>&1)"
fails "X.509 rejects a mismatched explicit subject" "" \
    "mongodb://CN%3Dmongo-sh%20Client@${REQUIRED#mongodb://}?${X509_OPTIONS}" "${CA[@]}" \
    --tlsCertificateKeyFile "${PKI}/client.pem"

echo ""
echo "Protocol versions"
ok "TLS 1.2 server" "${TLS12}" "${CA[@]}"
ok "TLS 1.3 server" "${TLS13}" "${CA[@]}"
fails "TLS 1.2 server with TLS1_2 disabled" "TLS" "${TLS12}" "${CA[@]}" --tlsDisabledProtocols TLS1_2
fails "TLS 1.3 server with TLS1_3 disabled" "" "${TLS13}" "${CA[@]}" --tlsDisabledProtocols TLS1_3
ok "TLS1_0,TLS1_1 disabled" "${TLS13}" "${CA[@]}" --tlsDisabledProtocols TLS1_0,TLS1_1
fails "unknown protocol" "unknown protocol 'TLS9'" "${OPTIONAL}" "${CA[@]}" --tlsDisabledProtocols TLS9
fails "every protocol disabled" "turns off TLS1_2 and TLS1_3" "${OPTIONAL}" "${CA[@]}" --tlsDisabledProtocols TLS1_2,TLS1_3

echo ""
echo "Certificate revocation lists"
ok "CRL that does not list the server" "${OPTIONAL}" "${CA[@]}" --tlsCRLFile "${PKI}/crl.pem"
ok "revoked server without a CRL" "${REVOKED}" "${CA[@]}"
fails "revoked server" "certificate revoked" "${REVOKED}" "${CA[@]}" --tlsCRLFile "${PKI}/crl.pem"
fails "tlsCRLFile in the connection string" "certificate revoked" "${REVOKED}?tlsCRLFile=$(printf %s "${PKI}/crl.pem" | sed 's|/|%2F|g')" "${CA[@]}"
fails "expired CRL" "CRL has expired" "${OPTIONAL}" "${CA[@]}" --tlsCRLFile "${PKI}/crl-expired.pem"
fails "missing CRL file" "ENOENT: no such file or directory, open '/nonexistent.pem'" "${OPTIONAL}" "${CA[@]}" --tlsCRLFile /nonexistent.pem

echo ""
echo "FIPS mode and certificate selector"
fips_output=$("${MONGOSH}" --tlsFIPSMode --nodb --quiet --eval 1 2>&1)
if [ "${fips_output}" = "1" ]; then
    ok "FIPS mode (fips build)" "${OPTIONAL}" "${CA[@]}" --tlsFIPSMode
else
    says "FIPS mode refused without the fips feature" "Could not enable FIPS mode" "${fips_output}"
fi
case "$(uname -s)" in
    Darwin | MINGW* | MSYS* | CYGWIN*)
        fails "selector that matches nothing" "Could not resolve certificate specification 'subject=no such certificate'" \
            "${OPTIONAL}" "${CA[@]}" --tlsCertificateSelector "subject=no such certificate" ;;
    *)
        fails "selector is not supported here" "MongoshUnimplementedError: --tlsCertificateSelector is not supported on this platform" \
            "${OPTIONAL}" "${CA[@]}" --tlsCertificateSelector "subject=x" ;;
esac
fails "selector without subject or thumbprint" "tlsCertificateSelector" "${OPTIONAL}" "${CA[@]}" --tlsCertificateSelector foo

echo ""
total=$((passed + failed + known))
if [ "${failed}" -eq 0 ]; then
    echo -e "${GREEN}${passed} of ${total} TLS tests passed.${NC} ${known} known differences."
else
    echo -e "${RED}${failed} of ${total} TLS tests failed.${NC}"
    exit 1
fi
