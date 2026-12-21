#!/bin/bash
# Generate the throwaway PKI the TLS tests use, in the directory given as the
# first argument. Runs inside the mongo image (OpenSSL 3), see run.sh.
#
#   ca.pem                    test CA
#   server.pem                localhost / 127.0.0.1, certificate + key (for mongod)
#   wrongname.pem             a server certificate for another host name
#   revoked.pem               a server certificate the CA has revoked
#   crl.pem                   CRL revoking revoked.pem, valid for 30 days
#   crl-expired.pem           the same CRL, already past its next update
#   client.pem                client certificate + PKCS#8 key
#   client-pkcs1.pem          ... with a PKCS#1 ("RSA PRIVATE KEY") key
#   client-ec.pem             ... with a P-256 SEC1 ("EC PRIVATE KEY") key
#   client-enc-pkcs8.pem      ... with an encrypted PKCS#8 key (password: secret)
#   client-enc-uri.pem        ... with a key-first CRLF PEM (password: a b+c d)
#   client-enc-aes.pem        ... with a traditional AES-256-CBC encrypted key
#   client-enc-des3.pem       ... with a traditional DES-EDE3-CBC encrypted key
#   client-enc-ec.pem         ... with a traditional AES-128-CBC encrypted EC key
#   client.p12                the client identity as PKCS#12 (password: secret)
set -euo pipefail
cd "$1"

cat > openssl.cnf <<'EOF'
[ ca ]
default_ca = test_ca
[ test_ca ]
dir = .
database = ./index.txt
new_certs_dir = ./newcerts
serial = ./serial
crlnumber = ./crlnumber
default_md = sha256
default_days = 365
default_crl_days = 30
policy = policy_any
copy_extensions = none
unique_subject = no
[ policy_any ]
commonName = supplied
[ server_ext ]
basicConstraints = critical, CA:FALSE
keyUsage = critical, digitalSignature, keyEncipherment
extendedKeyUsage = serverAuth, clientAuth
subjectAltName = DNS:localhost, IP:127.0.0.1
[ wrongname_ext ]
basicConstraints = critical, CA:FALSE
keyUsage = critical, digitalSignature, keyEncipherment
extendedKeyUsage = serverAuth, clientAuth
subjectAltName = DNS:wronghost.example
[ client_ext ]
basicConstraints = critical, CA:FALSE
keyUsage = critical, digitalSignature, keyEncipherment
extendedKeyUsage = clientAuth
EOF
mkdir -p newcerts
: > index.txt
echo 1000 > serial
echo 1000 > crlnumber

openssl req -x509 -newkey rsa:2048 -nodes -keyout ca.key -out ca.pem -days 365 \
    -subj "/CN=mongo-sh test CA" \
    -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign,cRLSign" 2>/dev/null

issue() { # name subject extensions [key options...]
    local name="$1" subject="$2" ext="$3"
    shift 3
    openssl req -new -nodes "$@" -keyout "$name.key" -out "$name.csr" -subj "$subject" 2>/dev/null
    openssl ca -batch -config openssl.cnf -cert ca.pem -keyfile ca.key -extensions "$ext" \
        -in "$name.csr" -out "$name.crt" 2>/dev/null
    openssl x509 -in "$name.crt" -out "$name.crt"
}

issue server "/CN=localhost" server_ext -newkey rsa:2048
issue wrongname "/CN=wronghost.example" wrongname_ext -newkey rsa:2048
issue revoked "/CN=localhost" server_ext -newkey rsa:2048
issue client "/CN=mongo-sh client" client_ext -newkey rsa:2048
issue client-ec "/CN=mongo-sh ec client" client_ext -newkey ec -pkeyopt ec_paramgen_curve:prime256v1

for name in server wrongname revoked client; do cat "$name.crt" "$name.key" > "$name.pem"; done

openssl rsa -in client.key -traditional -out client-pkcs1.key 2>/dev/null
cat client.crt client-pkcs1.key > client-pkcs1.pem
openssl ec -in client-ec.key -out client-ec-sec1.key 2>/dev/null
cat client-ec.crt client-ec-sec1.key > client-ec.pem

openssl pkcs8 -topk8 -v2 aes-256-cbc -in client.key -passout pass:secret -out client-enc-pkcs8.key
cat client.crt client-enc-pkcs8.key > client-enc-pkcs8.pem
openssl pkcs8 -topk8 -v2 aes-256-cbc -in client.key -passout 'pass:a b+c d' -out client-enc-uri.key
# Exercise CRLF and key-first PEM parsing with the same test identity.
sed 's/$/\r/' client-enc-uri.key client.crt > client-enc-uri.pem
openssl rsa -in client.key -traditional -aes256 -passout pass:secret -out client-enc-aes.key 2>/dev/null
cat client.crt client-enc-aes.key > client-enc-aes.pem
openssl rsa -in client.key -traditional -des3 -passout pass:secret -out client-enc-des3.key 2>/dev/null
cat client.crt client-enc-des3.key > client-enc-des3.pem
openssl ec -in client-ec.key -aes128 -passout pass:secret -out client-enc-ec.key 2>/dev/null
cat client-ec.crt client-enc-ec.key > client-enc-ec.pem

openssl pkcs12 -export -in client.crt -inkey client.key -name "mongo-sh client" \
    -passout pass:secret -out client.p12 -legacy 2>/dev/null \
    || openssl pkcs12 -export -in client.crt -inkey client.key -name "mongo-sh client" -passout pass:secret -out client.p12

openssl ca -config openssl.cnf -cert ca.pem -keyfile ca.key -revoke revoked.crt 2>/dev/null
openssl ca -config openssl.cnf -cert ca.pem -keyfile ca.key -gencrl -out crl.pem 2>/dev/null
openssl ca -config openssl.cnf -cert ca.pem -keyfile ca.key -gencrl -crlsec 1 \
    -out crl-expired.pem 2>/dev/null

# mongod runs as another user in its container.
chmod 644 ./*.pem ./*.key ./*.p12
