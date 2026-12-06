#!/usr/bin/env bash
# THE REAL PRODUCTS FOR ONE LIVE RUN: the platform services and providers
# whose health hlth reads, each in rootless podman of the account that runs
# the scenario, listening on the loopback only, on acquired ports (aoex util
# acquire port), removed at the end.
#
#   products.sh available <product>…    exit 0 when podman and every product's image are here
#   products.sh start <product> <dir>   start it; <dir>/<product>.* receive its facts (below)
#   products.sh stop <dir>              stop and remove every container started into <dir>
#   products.sh exec <dir> <product> <cmd>…   run a command in that product's container
#
# Products and what <dir> receives:
#   keycloak   Keycloak 26 (start-dev, health on), an account `probe` of the master realm with
#              its password in <dir>/keycloak.password (0600):  keycloak.http  keycloak.mgmt (ports)
#   wikijs     Wiki.js 2 on SQLite, its setup finalized (an admin made): wikijs.port
#   pomerium   Pomerium in front of the Wiki.js of <dir> (start wikijs first; a public
#              route, a route behind the login): pomerium.port
#   haproxy    HAProxy 3 in front of the Keycloak of <dir> (start keycloak first): one
#              backend of two servers, Keycloak's management port and a dead port, health
#              checked each second; haproxy.stats  haproxy.port  haproxy.dead
#   vault      HashiCorp Vault in dev mode, root token in <dir>/vault.token: vault.port
#   kubernetes k3s's Kubernetes API server (no agent, no privileges), a static token
#              in <dir>/kubernetes.token, its CA in <dir>/kubernetes-ca.pem: kubernetes.port
#   gitlab     GitLab CE 18.5 (Omnibus, no monitoring), a read_api personal access token of
#              root made by gitlab-rails in <dir>/gitlab.token; gitlab.port (some minutes to start)
#   ceph       a Ceph 19 cluster in one container of its own network: one monitor `a`, one
#              manager, two OSDs on memstore (no device, no privilege), auth off, size 1 —
#              HEALTH_OK once up; the daemons' pids in /var/run/ceph/<daemon>.pid inside
#   pgaf       a pg_auto_failover formation `default` in one container: the monitor and
#              two PostgreSQL nodes (node1 primary, node2 standby), trust on the loopback
#              inside; pgaf.port (node1's port, published)
#
# A run that fails before its stop leaves nothing behind: a guard removes every
# container of <dir> after LIVE_TTL seconds (default 1200). The images are not
# pulled here (a scenario SKIPs without them); the pg_auto_failover image is built
# from op/ao fleet/nodes/install/keycloak-cluster/pgaf.Containerfile.
set -euo pipefail
KEYCLOAK_IMAGE="${KEYCLOAK_IMAGE:-quay.io/keycloak/keycloak:26.8.2}"
WIKIJS_IMAGE="${WIKIJS_IMAGE:-ghcr.io/requarks/wiki:2.5.315}"
POMERIUM_IMAGE="${POMERIUM_IMAGE:-docker.io/pomerium/pomerium:v0.33.6}"
HAPROXY_IMAGE="${HAPROXY_IMAGE:-docker.io/library/haproxy:3.2}"
VAULT_IMAGE="${VAULT_IMAGE:-docker.io/hashicorp/vault:1.20}"
K3S_IMAGE="${K3S_IMAGE:-docker.io/rancher/k3s:v1.31.4-k3s1}"
PGAF_IMAGE="${PGAF_IMAGE:-localhost/ao-kc-pgaf:18.7-2.2}"
GITLAB_IMAGE="${GITLAB_IMAGE:-docker.io/gitlab/gitlab-ce:18.5.2-ce.0}"
CEPH_IMAGE="${CEPH_IMAGE:-quay.io/ceph/ceph:v19.2.3}"

image_of() {
  case "$1" in
    keycloak) echo "$KEYCLOAK_IMAGE" ;; wikijs) echo "$WIKIJS_IMAGE" ;; pomerium) echo "$POMERIUM_IMAGE" ;;
    haproxy) echo "$HAPROXY_IMAGE" ;; vault) echo "$VAULT_IMAGE" ;; kubernetes) echo "$K3S_IMAGE" ;; pgaf) echo "$PGAF_IMAGE" ;; gitlab) echo "$GITLAB_IMAGE" ;; ceph) echo "$CEPH_IMAGE" ;;
    *) echo "products.sh: no product $1" >&2; exit 2 ;;
  esac
}

ports() { aoex util acquire port --count "$1" --hold-secs "${LIVE_TTL:-1200}"; }

# wait until a command succeeds (at most $1 tries, 1 s apart)
until_ok() { local n=$1; shift; for _ in $(seq "$n"); do "$@" > /dev/null 2>&1 && return 0; sleep 1; done; return 1; }

guard() {   # remove the containers of <dir> after the TTL, once per <dir>
  local dir=$1
  [ -e "$dir/guard-pid" ] && return 0
  { setsid bash -c "sleep ${LIVE_TTL:-1200}; for c in \$(cat '$dir'/*.container 2>/dev/null); do podman rm -f \"\$c\" > /dev/null 2>&1; done" > /dev/null 2>&1 < /dev/null & echo $! > "$dir/guard-pid"; }
}

run() {     # run <dir> <product> <podman run args…>
  local dir=$1 p=$2; shift 2
  local name="ao-hlth-live-$p-$$-$RANDOM"
  echo "$name" > "$dir/$p.container"
  podman run -d --rm --name "$name" "$@" > /dev/null
}

cmd="${1:?available|start|stop|exec}"
case "$cmd" in
available)
  shift; command -v podman > /dev/null 2>&1 || exit 1
  for p in "$@"; do podman image exists "$(image_of "$p")" || exit 1; done
  ;;
start)
  p="${2:?a product}"; dir="${3:?a directory}"; mkdir -p "$dir"; dir="$(cd "$dir" && pwd)"; img="$(image_of "$p")"
  guard "$dir"
  case "$p" in
  keycloak)
    read -r http mgmt <<<"$(ports 2)"
    # an account that can log in (the master realm's first one), its password made here
    ( umask 077; head -c 18 /dev/urandom | base64 | tr -d '/+=' > "$dir/keycloak.password" )
    run "$dir" keycloak -p "127.0.0.1:$http:8080" -p "127.0.0.1:$mgmt:9000" -e KC_BOOTSTRAP_ADMIN_USERNAME=probe -e KC_BOOTSTRAP_ADMIN_PASSWORD="$(cat "$dir/keycloak.password")" "$img" start-dev --health-enabled=true
    echo "$http" > "$dir/keycloak.http"; echo "$mgmt" > "$dir/keycloak.mgmt"
    until_ok 120 curl -fs "http://127.0.0.1:$mgmt/health/ready" || { echo "keycloak did not become ready" >&2; exit 1; }
    # plain http from outside the container: the master realm asks for HTTPS there by default
    podman exec -e PW="$(cat "$dir/keycloak.password")" "$(cat "$dir/keycloak.container")" sh -c \
      'c=/tmp/kcadm.config; /opt/keycloak/bin/kcadm.sh config credentials --server http://localhost:8080 --realm master --user probe --password "$PW" --config $c > /dev/null 2>&1 && /opt/keycloak/bin/kcadm.sh update realms/master -s sslRequired=NONE --config $c; r=$?; rm -f $c; exit $r' \
      || { echo "keycloak: the master realm did not take sslRequired=NONE" >&2; exit 1; }
    ;;
  wikijs)
    port="$(ports 1)"
    run "$dir" wikijs -p "127.0.0.1:$port:3000" -e DB_TYPE=sqlite -e DB_FILEPATH=/tmp/wiki.sqlite "$img"
    echo "$port" > "$dir/wikijs.port"
    until_ok 90 curl -fs "http://127.0.0.1:$port/" || { echo "wikijs did not answer" >&2; exit 1; }
    pw="$(head -c 18 /dev/urandom | base64 | tr -d '/+=')"
    curl -fs -X POST -H 'Content-Type: application/json' \
      -d "{\"adminEmail\":\"admin@wiki.test\",\"adminPassword\":\"$pw\",\"adminPasswordConfirm\":\"$pw\",\"siteUrl\":\"http://127.0.0.1:$port\",\"telemetry\":false}" \
      "http://127.0.0.1:$port/finalize" > /dev/null
    # the setup restarts the server: wait for a page that is no longer the setup's
    for _ in $(seq 90); do
      t="$(curl -s "http://127.0.0.1:$port/en/home" || true)"
      case "$t" in *'<title>'*) case "$t" in *'Wiki.js Setup'*) ;; *) break ;; esac ;; esac
      sleep 1
    done
    case "$t" in *'<title>'*) ;; *) echo "wikijs did not come back after its setup" >&2; exit 1 ;; esac
    ;;
  pomerium)
    wiki="$(cat "$dir/wikijs.port")"; port="$(ports 1)"
    cat > "$dir/pomerium.yaml" <<YAML
address: 0.0.0.0:8080
insecure_server: true
authenticate_service_url: https://authenticate.pomerium.app
shared_secret: $(head -c 32 /dev/urandom | base64)
cookie_secret: $(head -c 32 /dev/urandom | base64)
routes:
  - from: http://127.0.0.1:$port
    to: http://127.0.0.1:$wiki
    allow_public_unauthenticated_access: true
  - from: http://private.wiki.test:$port
    to: http://127.0.0.1:$wiki
    policy: [{allow: {or: [{email: {is: nobody@wiki.test}}]}}]
YAML
    # its own network namespace (Pomerium binds internal ports of its own); the
    # Wiki.js port of the host forwarded into it, its entry published
    run "$dir" pomerium --network "pasta:-T,$wiki" -p "127.0.0.1:$port:8080" -v "$dir/pomerium.yaml:/pomerium/config.yaml:ro,Z" "$img"
    echo "$port" > "$dir/pomerium.port"
    until_ok 60 curl -fs "http://127.0.0.1:$port/" || { echo "pomerium did not serve" >&2; exit 1; }
    ;;
  haproxy)
    mgmt="$(cat "$dir/keycloak.mgmt")"; read -r stats port dead <<<"$(ports 3)"
    cat > "$dir/haproxy.cfg" <<CFG
defaults
  mode http
  timeout connect 2s
  timeout client 10s
  timeout server 10s
frontend stats
  bind 127.0.0.1:$stats
  stats enable
  stats uri /stats
frontend entry
  bind 127.0.0.1:$port
  default_backend keycloak
backend keycloak
  option httpchk GET /health/ready
  server kc1 127.0.0.1:$mgmt check inter 1s
  server kc2 127.0.0.1:$dead check inter 1s
CFG
    run "$dir" haproxy --network host -v "$dir/haproxy.cfg:/usr/local/etc/haproxy/haproxy.cfg:ro,Z" "$img"
    echo "$stats" > "$dir/haproxy.stats"; echo "$port" > "$dir/haproxy.port"; echo "$dead" > "$dir/haproxy.dead"
    # both servers checked once (UP or DOWN, no longer the initial state)
    for _ in $(seq 30); do
      csv="$(curl -fs "http://127.0.0.1:$stats/stats;csv" || true)"
      grep -q '^keycloak,kc1,.*,UP' <<<"$csv" && grep -q '^keycloak,kc2,.*,DOWN' <<<"$csv" && break
      sleep 1
    done
    ;;
  vault)
    # two ports: a dev Vault takes the next one as its cluster port
    read -r port _ <<<"$(ports 2)"
    head -c 24 /dev/urandom | base64 | tr -d '/+=' > "$dir/vault.token"; chmod 600 "$dir/vault.token"
    run "$dir" vault --network host -e SKIP_SETCAP=1 -e "VAULT_DEV_ROOT_TOKEN_ID=$(cat "$dir/vault.token")" -e "VAULT_DEV_LISTEN_ADDRESS=127.0.0.1:$port" "$img" server -dev
    echo "$port" > "$dir/vault.port"
    until_ok 60 curl -fs "http://127.0.0.1:$port/v1/sys/health" || { echo "vault did not become ready" >&2; exit 1; }
    ;;
  kubernetes)
    port="$(ports 1)"
    tok="$(head -c 24 /dev/urandom | base64 | tr -d '/+=')"
    printf '%s' "$tok" > "$dir/kubernetes.token"; chmod 600 "$dir/kubernetes.token"
    printf '%s,ao-probe,ao-probe-uid\n' "$tok" > "$dir/kubernetes-tokens.csv"
    run "$dir" kubernetes -p "127.0.0.1:$port:6443" -v "$dir/kubernetes-tokens.csv:/tokens.csv:ro,Z" "$img" server --disable-agent --kube-apiserver-arg=token-auth-file=/tokens.csv
    echo "$port" > "$dir/kubernetes.port"
    until_ok 120 curl -fsk -H "Authorization: Bearer $tok" "https://127.0.0.1:$port/api" || { echo "the Kubernetes API did not answer" >&2; exit 1; }
    podman cp "$(cat "$dir/kubernetes.container"):/var/lib/rancher/k3s/server/tls/server-ca.crt" "$dir/kubernetes-ca.pem"
    ;;
  gitlab)
    port="$(ports 1)"
    run "$dir" gitlab -p "127.0.0.1:$port:80" --shm-size 256m \
      -e GITLAB_OMNIBUS_CONFIG="external_url 'http://127.0.0.1:$port'; nginx['listen_port']=80; prometheus_monitoring['enable']=false; puma['worker_processes']=0; sidekiq['concurrency']=5" "$img"
    echo "$port" > "$dir/gitlab.port"
    until_ok 600 curl -fs -o /dev/null "http://127.0.0.1:$port/users/sign_in" || { echo "gitlab did not serve its sign-in page" >&2; exit 1; }
    tok="glpat-$(head -c 15 /dev/urandom | base64 | tr -d '/+=')"
    podman exec "$(cat "$dir/gitlab.container")" gitlab-rails runner \
      "u=User.find_by_username('root'); t=u.personal_access_tokens.create!(name: 'ao-probe', scopes: ['read_api'], expires_at: 2.days.from_now); t.set_token('$tok'); t.save!" > /dev/null
    printf '%s' "$tok" > "$dir/gitlab.token"; chmod 600 "$dir/gitlab.token"
    ;;
  ceph)
    cat > "$dir/ceph.sh" <<'SH'
set -e
fsid=$(cat /proc/sys/kernel/random/uuid)
mkdir -p /etc/ceph /var/lib/ceph/mon/ceph-a /var/lib/ceph/mgr/ceph-x /var/log/ceph /var/run/ceph
cat > /etc/ceph/ceph.conf <<CONF
[global]
fsid = $fsid
mon_host = [v2:127.0.0.1:3300,v1:127.0.0.1:6789]
public_network = 127.0.0.0/8
auth_cluster_required = none
auth_service_required = none
auth_client_required = none
auth_allow_insecure_global_id_reclaim = false
mon_data_avail_warn = 1
osd_objectstore = memstore
memstore_device_bytes = 268435456
osd_pool_default_size = 1
osd_pool_default_min_size = 1
mon_allow_pool_size_one = true
mon_warn_on_pool_no_redundancy = false
osd_crush_chooseleaf_type = 0
ms_bind_ipv6 = false
CONF
monmaptool --create --addv a '[v2:127.0.0.1:3300,v1:127.0.0.1:6789]' --fsid "$fsid" /tmp/monmap > /dev/null
ceph-mon --mkfs -i a --monmap /tmp/monmap
ceph-mon -i a --pid-file /var/run/ceph/mon.a.pid
for i in $(seq 60); do ceph -s > /dev/null 2>&1 && break; sleep 1; done
ceph-mgr -i x --pid-file /var/run/ceph/mgr.x.pid
for n in 0 1; do
  id=$(ceph osd create)
  mkdir -p /var/lib/ceph/osd/ceph-$id
  ceph-osd -i $id --mkfs > /dev/null 2>&1
  ceph-osd -i $id --pid-file /var/run/ceph/osd.$id.pid
done
touch /var/run/ceph/started
sleep infinity
SH
    run "$dir" ceph -v "$dir/ceph.sh:/ceph.sh:ro,Z" --entrypoint bash "$img" /ceph.sh
    c="$(cat "$dir/ceph.container")"
    for _ in $(seq 120); do
      h="$(podman exec "$c" ceph health 2>/dev/null || true)"
      o="$(podman exec "$c" ceph osd stat 2>/dev/null || true)"
      [ "$h" = HEALTH_OK ] && podman exec "$c" test -e /var/run/ceph/started && grep -q '2 osds: 2 up' <<<"$o" && break
      sleep 1
    done
    [ "$h" = HEALTH_OK ] || { echo "ceph did not reach HEALTH_OK ($h)" >&2; exit 1; }
    ;;
  pgaf)
    port="$(ports 1)"
    cat > "$dir/pgaf.sh" <<'SH'
set -e; cd /tmp
mon="postgres://autoctl_node@127.0.0.1:5000/pg_auto_failover?sslmode=disable"
pg_autoctl create monitor --pgdata /tmp/mon --pgport 5000 --hostname 127.0.0.1 --auth trust --no-ssl --run > /tmp/mon.log 2>&1 &
for i in $(seq 60); do pg_isready -h 127.0.0.1 -p 5000 -q && break; sleep 1; done
sleep 2
pg_autoctl create postgres --pgdata /tmp/n1 --pgport 5001 --hostname 127.0.0.1 --name node1 --auth trust --no-ssl --monitor "$mon" --run > /tmp/n1.log 2>&1 &
for i in $(seq 60); do pg_autoctl show state --pgdata /tmp/mon 2>/dev/null | grep -q 'single *| *single' && break; sleep 1; done
pg_autoctl create postgres --pgdata /tmp/n2 --pgport 5002 --hostname 127.0.0.1 --name node2 --auth trust --no-ssl --monitor "$mon" --run > /tmp/n2.log 2>&1 &
wait
SH
    # the image's entrypoint is bash: the script is its argument
    run "$dir" pgaf -p "127.0.0.1:$port:5001" -v "$dir/pgaf.sh:/pgaf.sh:ro,Z" "$img" /pgaf.sh
    echo "$port" > "$dir/pgaf.port"
    c="$(cat "$dir/pgaf.container")"
    for _ in $(seq 120); do
      s="$(podman exec "$c" pg_autoctl show state --pgdata /tmp/mon --json 2>/dev/null || true)"
      [ "$(grep -c '"current_group_state": "secondary"' <<<"$s")" = 1 ] && [ "$(grep -c '"current_group_state": "primary"' <<<"$s")" = 1 ] && break
      sleep 1
    done
    [ "$(grep -c '"current_group_state": "secondary"' <<<"$s")" = 1 ] || { echo "the formation did not reach primary + secondary" >&2; exit 1; }
    ;;
  esac
  ;;
exec)
  dir="${2:?a directory}"; p="${3:?a product}"; shift 3
  podman exec "$(cat "$dir/$p.container")" "$@"
  ;;
stop)
  dir="${2:?a directory}"
  for f in "$dir"/*.container; do [ -e "$f" ] && podman rm -f "$(cat "$f")" > /dev/null 2>&1 || true; done
  if [ -s "$dir/guard-pid" ]; then kill "$(cat "$dir/guard-pid")" 2> /dev/null || true; rm -f "$dir/guard-pid"; fi
  ;;
*) echo "products.sh: available|start|stop|exec" >&2; exit 2 ;;
esac
