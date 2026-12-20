#!/usr/bin/env bash
# The HSM check end to end against SoftHSM2 in a container (nothing is
# installed on the host): `aoex-hlth show hsm` on a real PKCS#11 module, the
# kit's helper ao-hsm-read publishing it, the agent's check hsm judging the
# published reading — token there, key there; after a wrong PIN (pkcs11-tool)
# the token says count low and the check warns; a good login resets it.
# Builds aoex-hlth here, runs it in a CentOS Stream 10 container with softhsm
# and opensc (pkcs11-tool), a throw-away token; the container is removed.
#   scripts/test-softhsm.sh            (podman; CARGO_TARGET_DIR honoured)
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
image="${AO_PKCS11_SOFTHSM_IMAGE:-localhost/ao-pkcs11-softhsm:1}"
if ! podman image exists "$image"; then
  printf 'FROM quay.io/centos/centos:stream10\nRUN dnf -y install softhsm opensc python3 && dnf clean all\n' | podman build -q -t "$image" -f - >/dev/null
fi
(cd "$here" && cargo build -q -p aoex-hlth)
bin="${CARGO_TARGET_DIR:-$here/target}/debug/aoex-hlth"
[ -x "$bin" ] || { echo "test-softhsm: no $bin" >&2; exit 1; }
tok=$(mktemp -d)
trap 'rm -rf "$tok"' EXIT
podman run --rm --network none -v "$bin:/t/aoex-hlth:ro,Z" -v "$here/specs/deploy/host/ao-hsm-read:/t/ao-hsm-read:ro,Z" -v "$tok:/tok:Z" "$image" bash -ec '
  printf "directories.tokendir = /tok\nobjectstore.backend = file\n" > /tmp/softhsm2.conf
  export SOFTHSM2_CONF=/tmp/softhsm2.conf AO_HOME=/tmp/appl AO_DATA=/tmp/data AO_HLTH_NOTIFY=off
  m=/usr/lib64/pkcs11/libsofthsm2.so
  softhsm2-util --init-token --free --label ao-unseal --so-pin 0000 --pin 123456 >/dev/null
  pkcs11-tool --module $m --token-label ao-unseal --login --pin 123456 --keypairgen --key-type rsa:3072 --label ao-openbao-unseal --id 01 >/dev/null
  ok() { echo "ok: $*"; }
  # 1. show hsm: the facts and the findings, exit 0
  /t/aoex-hlth show hsm --pkcs11-module softhsm --token-label ao-unseal --key-label ao-openbao-unseal > /tmp/s.txt
  grep -q "token \"ao-unseal\"" /tmp/s.txt && grep -q "public-key \"ao-openbao-unseal\" RSA 3072 bits id 01" /tmp/s.txt && grep -q "^status ok" /tmp/s.txt
  ! grep -q "private-key" /tmp/s.txt
  ok "show hsm (text): token, public key, no private object, status ok"
  # 2. the helper publishes; the agent check reads the published answer
  mkdir -p /tmp/readings $AO_HOME/config/hlth
  AO_HSM_READ_BIN=/t/aoex-hlth AO_HSM_MODULE=softhsm /t/ao-hsm-read > /tmp/readings/ao-hsm-read.out
  head -1 /tmp/readings/ao-hsm-read.out | grep -qx "ao-hsm-read 1"
  printf "node: n1\nnode_adapter: {readings: /tmp/readings, disks: [], failed_units: false, time_sync: false, disk_health: false, ib_sm: false}\nsecrets: {enabled: false}\nhsm: {token_label: ao-unseal, key_labels: [ao-openbao-unseal], helper: /nonexistent/ao-hsm-read}\n" > $AO_HOME/config/hlth/hlth.yaml
  /t/aoex-hlth check --class request --component node --output json > /tmp/c.json
  python3 -c "import json; s=json.load(open(\"/tmp/c.json\"))[\"checks\"][\"node:hsm\"][0]; assert s[\"status\"]==\"pass\", s"
  ok "helper ao-hsm-read published, check hsm passes"
  # 3. a wrong PIN: count low, the check warns (exit 1), show hsm exits 1
  pkcs11-tool --module $m --token-label ao-unseal --login --pin 999999 -O >/dev/null 2>&1 && exit 1 || true
  rc=0; /t/aoex-hlth show hsm --pkcs11-module softhsm --token-label ao-unseal --output json > /tmp/l.json || rc=$?; test $rc -eq 1
  python3 -c "import json; s=json.load(open(\"/tmp/l.json\")); t=s[\"facts\"][\"slots\"][0][\"token\"]; assert t[\"user_pin\"]==\"count-low\" and t[\"flags\"][\"user_pin_count_low\"], t"
  AO_HSM_READ_BIN=/t/aoex-hlth AO_HSM_MODULE=softhsm /t/ao-hsm-read > /tmp/readings/ao-hsm-read.out
  rc=0; /t/aoex-hlth check --class request --component node --output json > /tmp/c.json || rc=$?; test $rc -eq 1
  python3 -c "import json; s=json.load(open(\"/tmp/c.json\"))[\"checks\"][\"node:hsm\"][0]; assert s[\"status\"]==\"warn\" and \"count low\" in s[\"output\"], s"
  ok "after a wrong PIN: user PIN count-low, show hsm exit 1, check hsm warn"
  # 4. a good login resets it
  pkcs11-tool --module $m --token-label ao-unseal --login --pin 123456 -O >/dev/null
  /t/aoex-hlth show hsm --pkcs11-module softhsm --token-label ao-unseal > /dev/null
  ok "after a good login: status ok again"
  # 5. the expected key missing: fail, exit 2
  rc=0; /t/aoex-hlth show hsm --pkcs11-module softhsm --token-label ao-unseal --key-label no-such-key > /tmp/f.txt || rc=$?; test $rc -eq 2
  grep -q "fail key:no-such-key" /tmp/f.txt
  ok "a missing key label fails (exit 2)"
  echo "hlth hsm against SoftHSM2: ok"'
