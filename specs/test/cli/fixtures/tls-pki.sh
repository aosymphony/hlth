#!/usr/bin/env bash
# tls-pki.sh DIR — a throw-away PKI for the trust scenario: the estate's CA
# (ca.pem), a server certificate for localhost it signed (server.pem,
# server.key) and a second CA that signed nothing here (other-ca.pem).
set -euo pipefail
d="$1"; mkdir -p "$d"; cd "$d"
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -keyout ca.key -out ca.pem -subj "/CN=hlth test estate CA" -days 400 2>/dev/null
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -keyout other-ca.key -out other-ca.pem -subj "/CN=hlth test other CA" -days 400 2>/dev/null
openssl req -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -keyout server.key -out server.csr -subj "/CN=localhost" 2>/dev/null
printf 'subjectAltName=DNS:localhost\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\n' > ext.cnf
openssl x509 -req -in server.csr -CA ca.pem -CAkey ca.key -CAcreateserial -out server.pem -days 400 -extfile ext.cnf 2>/dev/null
