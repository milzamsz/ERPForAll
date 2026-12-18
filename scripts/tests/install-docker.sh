#!/usr/bin/env bash
# SPDX-License-Identifier: MIT OR Apache-2.0
# Opt-in integration smoke with a real release image, PostgreSQL and browser login.
set -euo pipefail
installer="$(cd "$(dirname "$0")/.." && pwd)/install-docker.sh"
root=$(mktemp -d)
state=$root/instance
port=${ERP_DOCKER_TEST_PORT:-39869}
major=${ERP_DOCKER_TEST_PG_VERSION:-18}
clean() {
  if [[ -f $state/compose.yaml && -f $state/.env ]]; then
    (cd "$state" && docker compose down --volumes --remove-orphans)
  fi
  rm -rf "$root"
}
trap clean EXIT
help=$("$installer" --help)
[[ $help == *"--image"* && $help == *"--pg-version"* ]]
mkdir "$root/no-docker"
printf '#!/bin/sh\necho "unexpected Docker invocation" >&2\nexit 1\n' > "$root/no-docker/docker"
chmod +x "$root/no-docker/docker"
expect_pg_error() {
  local reason=$1 error
  shift
  if error=$(PATH="$root/no-docker:$PATH" "$installer" --state-dir "$state" "$@" 2>&1) || [[ $error != *"$reason"* ]]; then
    echo "expected a version refusal before Docker: $reason" >&2
    exit 1
  fi
}
for invalid in 17 018 19.0 latest; do expect_pg_error '--pg-version must' --pg-version "$invalid"; done
[[ ! -e $state ]]
if "$installer" --port 0 >/dev/null 2>&1; then exit 1; fi
options=(--port "$port")
if [[ -n ${ERP_DOCKER_TEST_IMAGE:-} ]]; then
  options+=(--image "$ERP_DOCKER_TEST_IMAGE")
elif [[ -n ${ERP_DOCKER_TEST_TAG:-} ]]; then
  options+=(--tag "$ERP_DOCKER_TEST_TAG")
fi
if [[ -n ${ERP_DOCKER_TEST_PG_VERSION:-} ]]; then
  options+=(--pg-version "$major")
fi
"$installer" --state-dir "$state" "${options[@]}"
cd "$state"
if [[ -z ${ERP_DOCKER_TEST_IMAGE:-} && -z ${ERP_DOCKER_TEST_TAG:-} ]]; then
  [[ $(cat image-source) == ghcr.io/indoerp/erpforall:1.1.0 ]]
fi
[[ -e login-verified && -s image && -s private/admin-password ]]
[[ $(docker compose exec -T app id -u < /dev/null) != 0 ]]
[[ $(docker compose port app 8080) == "127.0.0.1:$port" ]]
db=$(docker compose ps -q db)
[[ $(docker inspect -f '{{len .HostConfig.PortBindings}}' "$db") == 0 ]]
sql() { docker compose exec -T db psql -XqAt -U postgres -d erpforall -v ON_ERROR_STOP=1 -c "$1" < /dev/null; }
[[ $(cat pg-version) == "$major" ]]
[[ $(sql "SELECT current_setting('server_version_num')::integer / 10000") == "$major" ]]
[[ $(sql "SELECT count(*) FROM pg_roles WHERE rolname IN ('erp_owner','erp_request','erp_node','erp_maint') AND NOT rolsuper") == 4 ]]
[[ $(sql "SELECT count(*) FROM ir_module_module WHERE name IN ('web','contacts') AND state='installed'") == 2 ]]
sql 'CREATE SCHEMA installer_test; CREATE TABLE installer_test.marker (n integer); INSERT INTO installer_test.marker VALUES (1);'
before=$(cksum private/admin-password db-identity)
if [[ $major == 18 ]]; then
  # Restore the previous installer's on-disk layout with just the literal Compose tag.
  rm pg-version
  other=19
else
  other=18
fi
config_before=$(cksum compose.yaml .env image image-source)
expect_pg_error "uses PostgreSQL $major" --pg-version "$other"
[[ $(cksum compose.yaml .env image image-source) == "$config_before" ]]
[[ $major != 18 || ! -e pg-version ]]
docker compose down
"$installer" --state-dir "$state"
[[ $(cksum private/admin-password db-identity) == "$before" && $(cat pg-version) == "$major" ]]
[[ $(sql "SELECT current_setting('server_version_num')::integer / 10000") == "$major" ]]
[[ $(sql 'SELECT n FROM installer_test.marker') == 1 ]]
[[ $(curl --noproxy '*' -sS -o /dev/null -w '%{http_code}' "http://127.0.0.1:$port/erp/health/ready") == 200 ]]
if "$installer" --state-dir "$state" --image example.invalid/other:1 >/dev/null 2>&1; then exit 1; fi
printf 'Docker install on PostgreSQL %s, readiness, authenticated bootstrap and persistent restart passed.\n' "$major"
