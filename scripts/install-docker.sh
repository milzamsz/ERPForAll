#!/usr/bin/env bash
# SPDX-License-Identifier: MIT OR Apache-2.0
set -euo pipefail
umask 077

usage() {
  cat <<'EOF'
Usage: scripts/install.sh --docker [--state-dir DIR] [--port N] [--pg-version MAJOR]
       [--tag TAG | --image REFERENCE] [--modules LIST] [--without-demo]
       bash scripts/install-docker.sh [the same options]

Run ERPForAll locally using Docker Engine, Docker Compose v2 and curl.
  --state-dir DIR      Installation settings and private credentials (default ~/.erpforall/docker)
  --port N             Port on 127.0.0.1 (default 8069)
  --pg-version MAJOR   PostgreSQL major (18 or later, default 18 on first install)
  --modules LIST       Comma-separated module names (default web,contacts)
  --without-demo       Start without sample transactions (default includes demos)
  --tag TAG            Public ghcr.io/indoerp/erpforall tag (default 1.1.0 on first install)
  --image REF          Full pullable image, including a tag or @sha256 digest
  -h, --help           Show this help

A rerun reuses the same database, PostgreSQL major, credentials, image digest and port.
EOF
}
die() { printf 'install-docker: %s\n' "$*" >&2; exit 1; }
state="${HOME}/.erpforall/docker"
requested_image= requested_port= requested_pg_version= requested_modules= requested_data=
while (($#)); do
  case "$1" in
    -h|--help) usage; exit 0 ;;
    --without-demo) requested_data=empty; shift ;;
    --state-dir|--port|--pg-version|--modules|--tag|--image)
      [[ $# -ge 2 && -n $2 && $2 != --* ]] || die "missing value for $1"
      case "$1" in
        --state-dir) state=$2 ;;
        --modules)
          [[ $2 =~ ^[a-z][a-z0-9_]*(,[a-z][a-z0-9_]*)*$ ]] || die 'invalid module list'
          requested_modules=$2 ;;
        --port) requested_port=$2 ;;
        --pg-version) requested_pg_version=$2 ;;
        --tag|--image)
          [[ -z $requested_image ]] || die 'choose one of --tag and --image'
          if [[ $1 == --tag ]]; then
            [[ $2 =~ ^[[:alnum:]_][[:alnum:]_.-]{0,127}$ ]] || die 'invalid image tag'
            requested_image="ghcr.io/indoerp/erpforall:$2"
          else
            [[ $2 =~ ^[a-z0-9][[:alnum:]_./:@-]*(:[[:alnum:]_.-]+|@sha256:[0-9a-f]{64})$ ]] || die 'expected an image with a tag or digest'
            requested_image=$2
          fi ;;
      esac
      shift 2 ;;
    *) die "unknown option $1 (try --help)" ;;
  esac
done
[[ -z $requested_port || ( $requested_port =~ ^[1-9][0-9]{0,4}$ && $requested_port -ge 1024 && $requested_port -le 65535 ) ]] || die '--port must be between 1024 and 65535'
valid_pg_major() { [[ $1 =~ ^(1[89]|[2-9][0-9]|[1-9][0-9]{2,})$ ]]; }
[[ -z $requested_pg_version ]] || valid_pg_major "$requested_pg_version" || die '--pg-version must be a whole PostgreSQL major of 18 or later'
select_pg_version() {
  local saved= image= configured=
  if [[ -f $state/pg-version ]]; then
    saved=$(cat "$state/pg-version")
    valid_pg_major "$saved" || die 'invalid saved PostgreSQL major in pg-version'
  fi
  # Earlier installers recorded postgres:18 only in their generated Compose file.
  if [[ -f $state/compose.yaml ]]; then
    image=$(awk '/^  db:$/ { db=1; next } /^  [^ ]/ { db=0 } db && $1=="image:" { print $2; exit }' "$state/compose.yaml")
    configured=${image#postgres:}
    [[ $image == postgres:* ]] && valid_pg_major "$configured" || die 'cannot identify the database image in compose.yaml'
    [[ -z $saved || $saved == "$configured" ]] || die 'pg-version and the database image in compose.yaml disagree'
  elif [[ -f $state/db-identity && -z $saved ]]; then
    die 'missing PostgreSQL version for the existing database; restore the state directory'
  fi
  pg_version=${saved:-${configured:-${requested_pg_version:-18}}}
  [[ -z $requested_pg_version || $requested_pg_version == "$pg_version" ]] || die "this installation uses PostgreSQL $pg_version; use a separate state directory for PostgreSQL $requested_pg_version"
}
select_pg_version
command -v curl >/dev/null || die 'curl is required'
docker compose version >/dev/null || die 'Docker Compose v2 is required'
docker info >/dev/null || die 'start Docker and check access to its daemon'

random_hex() { od -An -N "$1" -tx1 /dev/urandom | tr -d ' \n'; }
record() { printf '%s\n' "$2" > "$1.tmp"; mv "$1.tmp" "$1"; }
mkdir -p "$state"
cd "$state"
state=$PWD
if [[ ! -e project && -n $(ls -A) ]]; then die "choose an empty state directory or an existing Docker installation"; fi
chmod 700 .
mkdir .installing 2>/dev/null || die "another installer holds $state/.installing; if interrupted, check it has stopped before removing that empty directory"
trap 'rmdir .installing' EXIT
# Another installer can finish between the preflight and lock acquisition.
select_pg_version
if [[ ! -f project ]]; then record project "erpforall-$(random_hex 8)"; fi
# Keep the install plan immutable across retries, including a failed first start.
if [[ -s modules ]]; then modules=$(cat modules)
elif [[ -e db-identity ]]; then modules=web,contacts
else modules=${requested_modules:-web,contacts}; fi
if [[ -s data-mode ]]; then data_mode=$(cat data-mode)
elif [[ -e db-identity ]]; then data_mode=demo
else data_mode=${requested_data:-demo}; fi
[[ $modules =~ ^[a-z][a-z0-9_]*(,[a-z][a-z0-9_]*)*$ && ( $data_mode == empty || $data_mode == demo ) ]] || die 'invalid saved setup'
[[ ! $requested_modules || $modules == "$requested_modules" ]] || die 'this installation has a different module plan'
[[ ! $requested_data || $data_mode == "$requested_data" ]] || die 'this installation has a different sample data policy'
record modules "$modules"
record data-mode "$data_mode"
IFS=, read -r -a module_args <<< "$modules"
demo_flag=--with-demo
if [[ $data_mode == empty ]]; then demo_flag=--without-demo; fi
project=$(cat project)
[[ $project =~ ^erpforall-[0-9a-f]{16}$ ]] || die 'invalid project marker'
if [[ ! -f port ]]; then
  port=${requested_port:-8069}
  if (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null; then die "port $port is in use; select --port N"; fi
  record port "$port"
fi
port=$(cat port)
[[ ! $requested_port || $port == "$requested_port" ]] || die "this installation uses port $port"
if [[ ! -f image-source ]]; then record image-source "${requested_image:-ghcr.io/indoerp/erpforall:1.1.0}"; fi
source_image=$(cat image-source)
[[ ! $requested_image || $source_image == "$requested_image" ]] || die "this installation uses $source_image; use a separate state directory for another image"

[[ -f pg-version ]] || record pg-version "$pg_version"

# Save the content-addressed distribution reference so future starts use the same application.
if [[ ! -s image ]]; then
  echo "==> Fetching the pinned application image"
  docker pull --platform linux/amd64 "$source_image" | tee pull.log
  digest=$(sed -n 's/^Digest: //p' pull.log)
  [[ $digest =~ ^sha256:[0-9a-f]{64}$ ]] || die 'registry returned no content-addressed image reference'
  if [[ $source_image == *@* ]]; then repository=${source_image%@*}; else repository=${source_image%:*}; fi
  record image "$repository@$digest"
fi
ERP_DOCKER_IMAGE=$(cat image)
ERP_DOCKER_PORT=$port
export ERP_DOCKER_IMAGE ERP_DOCKER_PORT
compose() { docker compose -p "$project" -f compose.yaml "$@"; }
mkdir -p private/runtime
if [[ -f db-identity ]]; then
  for credential in private/admin-password private/runtime/{owner,request,node}-url; do
    [[ -s $credential ]] || die "missing credential $credential; restore the state directory"
  done
fi
if [[ ! -f private/admin-password ]]; then record private/admin-password "$(random_hex 24)"; fi
for role in owner request node; do
  if [[ ! -f private/runtime/$role-url ]]; then
    record "private/runtime/$role-url" "postgres://erp_$role:$(random_hex 24)@db:5432/erpforall"
  fi
done
cat > private/runtime/server.toml <<EOF
database = 'erpforall'
database_url_file = 'request-url'
owner_database_url_file = 'owner-url'
node_database_url_file = 'node-url'
bind = '127.0.0.1:8069'
public_origin = 'http://127.0.0.1:$port'
proxy_mode = 'direct'
addons_path = ['/srv/erp/addons']
assets_manifest = '/srv/erp/assets/manifest.json'

[attachments]
write_store = 'main'
[attachments.stores.main]
kind = 'local'
path = '/var/lib/erp/attachments'
EOF
memory=$(docker info --format '{{.MemTotal}}')
if ((memory < 4294967296)); then
  limit=$((memory / 10 * 9))
  ((limit >= 268435456)) || die 'the Docker engine needs at least 300 MiB of memory'
  printf '\n[startup_limits]\n"process.memory_soft_bytes" = %s\n' "$limit" >> private/runtime/server.toml
fi

# Direct mode requires the ERP socket to listen on loopback inside its own namespace.
# A TCP relay in that namespace forwards the one port Docker publishes on host loopback.
cat > relay.conf <<'EOF'
pid /tmp/nginx.pid;
error_log /dev/stderr warn;
worker_processes 1;
events {}
stream {
  server {
    listen 8080;
    proxy_pass 127.0.0.1:8069;
  }
}
EOF
chmod 644 relay.conf
cat > compose.yaml <<YAML
services:
  db:
    image: postgres:$pg_version
    environment:
      POSTGRES_PASSWORD_FILE: /run/pg-secret/password
    volumes:
      - pgdata:/var/lib/postgresql
      - pgsecret:/run/pg-secret:ro
    healthcheck:
      test: ["CMD", "pg_isready", "-q", "-h", "127.0.0.1"]
      interval: 2s
      timeout: 3s
      retries: 45
  app:
    image: \${ERP_DOCKER_IMAGE:?}
    platform: linux/amd64
    user: erp
    ports:
      - "127.0.0.1:\${ERP_DOCKER_PORT:?}:8080"
    volumes:
      - config:/etc/erp:ro
      - runtime:/var/lib/erp
    depends_on:
      db:
        condition: service_healthy
  relay:
    image: nginx:alpine
    user: nginx
    network_mode: service:app
    entrypoint: ["nginx", "-g", "daemon off;"]
    volumes:
      - ./relay.conf:/etc/nginx/nginx.conf:ro
volumes:
  pgdata:
  pgsecret:
  config:
  runtime:
YAML
# Compose interpolates settings on every command, including later manual starts/stops.
printf 'COMPOSE_PROJECT_NAME=%s\nERP_DOCKER_IMAGE=%s\nERP_DOCKER_PORT=%s\n' "$project" "$ERP_DOCKER_IMAGE" "$port" > .env
if [[ -f db-identity ]] && ! docker volume inspect "${project}_pgdata" >/dev/null 2>&1; then
  die 'database volume is missing; restore this installation from its backup'
fi
if [[ ! -f db-identity ]]; then
  compose run --rm --no-deps -T -v pgsecret:/run/pg-secret:rw --entrypoint sh db -ec '
    if [ ! -s /run/pg-secret/password ]; then
      umask 077
      head -c 32 /dev/urandom | od -An -tx1 | tr -d " \n" > /run/pg-secret/new
      chown postgres:postgres /run/pg-secret/new
      mv /run/pg-secret/new /run/pg-secret/password
    fi' < /dev/null
fi
echo "==> Starting the database"
compose up -d --wait --wait-timeout 120 db
sql() {
  if [[ $# == 1 ]]; then
    compose exec -T db psql -XqwAt -v ON_ERROR_STOP=1 -U postgres -d "$1"
  else
    compose exec -T db psql -XqwAt -v ON_ERROR_STOP=1 -U postgres -d "$@" < /dev/null
  fi
}
server_major=$(sql postgres -c "SELECT current_setting('server_version_num')::integer / 10000")
[[ $server_major == "$pg_version" ]] || die "expected PostgreSQL $pg_version, server reports $server_major"
db_identity=$(sql postgres -c 'SELECT system_identifier FROM pg_control_system()')
if [[ -f db-identity ]]; then
  [[ $db_identity == "$(cat db-identity)" ]] || die 'unexpected PostgreSQL cluster; check the database volume'
else
  record db-identity "$db_identity"
fi

if [[ ! -f initialized ]]; then
  # Keep passwords off docker inspect, command lines and normal server logs.
  {
    printf '%s\n' "SET log_statement = 'none'; SET log_min_error_statement = 'panic';"
    for role in owner request node; do
      password=$(sed -E 's@^postgres://[^:]+:([a-f0-9]+)@\1@;s/@.*//' "private/runtime/$role-url")
      [[ $password =~ ^[a-f0-9]{48}$ ]] || die "invalid $role credential file"
      printf "SELECT 'CREATE ROLE erp_%s LOGIN PASSWORD ''%s''' WHERE NOT EXISTS (SELECT FROM pg_roles WHERE rolname='erp_%s') \\\\gexec\n" "$role" "$password" "$role"
    done
    cat <<'SQL'
SELECT 'CREATE ROLE erp_maint NOLOGIN' WHERE NOT EXISTS (SELECT FROM pg_roles WHERE rolname='erp_maint') \gexec
ALTER ROLE erp_node NOINHERIT;
GRANT erp_maint TO erp_owner;
SELECT 'CREATE DATABASE erpforall OWNER erp_owner' WHERE NOT EXISTS (SELECT FROM pg_database WHERE datname='erpforall') \gexec
SQL
  } | sql postgres
fi
# A restored copy has its own public origin and configuration volume.
if [[ ! -f initialized || -f configure-copy ]]; then
  tar -C private/runtime -cf - server.toml request-url owner-url node-url |
    compose run --rm --no-deps -T -v config:/etc/erp:rw --entrypoint sh app -ec 'cd /etc/erp && umask 077 && tar -xf - --no-same-owner'
  if [[ -f configure-copy ]]; then unlink configure-copy; fi
fi
if [[ ! -f initialized ]]; then
  echo "==> Initializing company and administrator"
  active=false
  if [[ $(sql erpforall -c "SELECT to_regclass('public.res_users') IS NOT NULL") == t ]]; then
    [[ $(sql erpforall -c "SELECT EXISTS(SELECT FROM res_users WHERE active AND login='admin')") != t ]] || active=true
  fi
  if [[ $active == false ]]; then
    compose run --rm --no-deps -T --entrypoint sh app -ec '
      umask 077
      admin=$(mktemp)
      trap '\''rm -f "$admin"'\'' EXIT
      cat > "$admin"
      erp db init --config /etc/erp/server.toml --admin-login admin --admin-password-file "$admin" "$1"
    ' sh "$demo_flag" < private/admin-password
  fi
  echo "==> Installing selected applications"
  compose run --rm --no-deps -T --entrypoint sh app -ec '
    DATABASE_URL=$(cat /etc/erp/owner-url)
    export DATABASE_URL
    erp module install -d erpforall "$@" --addons-path /srv/erp/addons
    erp db publish-grants --config /etc/erp/server.toml
    erp cluster login-selection publish -d erpforall --maintenance-role erp_maint --request-role erp_request
    erp db publish-grants --config /etc/erp/server.toml' sh "${module_args[@]}" < /dev/null
  touch initialized
fi
echo "==> Verifying application startup"
compose up -d app relay
base="http://127.0.0.1:$port"
ready=$(curl --noproxy '*' --retry 30 --retry-all-errors --retry-delay 2 --retry-max-time 70 --max-time 4 -fsS -o /dev/null -w '%{http_code}' "$base/erp/health/ready") && [[ $ready == 200 ]] || die 'server did not become ready; inspect docker compose logs in the state directory'
if [[ ! -f login-verified ]]; then
  tmp=$(mktemp -d "$state/.login.XXXXXXXX")
  trap 'rm -rf "$tmp"; rmdir .installing' EXIT
  curl --noproxy '*' -fsS --max-time 20 -c "$tmp/cookies" "$base/erp/login" > "$tmp/login"
  csrf=$(sed -n 's/.*"csrf":"\([^"]*\)".*/\1/p' "$tmp/login")
  [[ -n $csrf ]] || die 'login form has no CSRF token'
  printf 'db=erpforall&login=admin&password=%s&csrf_token=%s' "$(cat private/admin-password)" "$csrf" > "$tmp/form"
  status=$(curl --noproxy '*' -sS --max-time 20 -b "$tmp/cookies" -c "$tmp/cookies" -H "Origin: $base" --data-binary "@$tmp/form" -o /dev/null -w '%{http_code}' "$base/erp/login")
  [[ $status == 303 || $status == 302 ]] && grep -q '[[:space:]]session_id[[:space:]]' "$tmp/cookies" || die "admin login failed (HTTP $status)"
  [[ $(curl --noproxy '*' -sS --max-time 20 -b "$tmp/cookies" -o /dev/null -w '%{http_code}' "$base/erp") == 200 ]] || die 'authenticated GET /erp failed'
  touch login-verified
fi
printf '\nERPForAll is ready at %s/erp\nLogin: admin\nInitial password file: %s/private/admin-password\nCompose project: %s\n' "$base" "$state" "$project"
