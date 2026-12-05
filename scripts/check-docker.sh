#!/bin/sh
# SPDX-License-Identifier: MIT OR Apache-2.0
# Static checks of the Docker files. Builds and runs nothing.
set -eu
cd "$(dirname "$0")/.."
sh -n docker/entrypoint.sh
sh -n docker/postgres/init-roles.sh
if command -v shellcheck >/dev/null 2>&1; then shellcheck docker/entrypoint.sh docker/postgres/init-roles.sh; fi
env POSTGRES_PASSWORD=x ERP_OWNER_PASSWORD=x ERP_WEB_PASSWORD=x ERP_NODE_PASSWORD=x ERP_ADMIN_PASSWORD=x \
    ERP_PROXY_TOKEN=x docker compose -f docker-compose.yml config -q
echo "docker files: ok"
