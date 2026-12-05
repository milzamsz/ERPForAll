#!/bin/sh
# SPDX-License-Identifier: MIT OR Apache-2.0
#
# Container entrypoint: write the configuration from the environment, initialise the database on the first
# start, then run the server. Nothing is guessed: a missing or malformed setting stops the container with a message.
set -eu

die() { echo "erp-entrypoint: $*" >&2; exit 1; }

need() { eval "val=\${$1:-}"; [ -n "$val" ] || die "$1 is not set (see .env.example)"; }
safe() { # passwords and host names go into URLs and TOML unescaped
  case "$2" in *[!A-Za-z0-9._~-]*) die "$1 may only contain letters, digits and . _ ~ -" ;; esac
}

for v in ERP_OWNER_PASSWORD ERP_WEB_PASSWORD ERP_NODE_PASSWORD ERP_ADMIN_PASSWORD ERP_PROXY_TOKEN \
         ERP_PUBLIC_ORIGIN ERP_TRUSTED_PROXY; do need "$v"; done
for v in ERP_OWNER_PASSWORD ERP_WEB_PASSWORD ERP_NODE_PASSWORD; do eval "safe $v \"\${$v}\""; done
[ "${#ERP_ADMIN_PASSWORD}" -ge 12 ] || die "ERP_ADMIN_PASSWORD needs at least 12 characters"
case "$ERP_PROXY_TOKEN" in *[!0-9a-f]*) die "ERP_PROXY_TOKEN must be 64 lowercase hex characters (openssl rand -hex 32)" ;; esac
[ "${#ERP_PROXY_TOKEN}" -eq 64 ] || die "ERP_PROXY_TOKEN must be 64 lowercase hex characters (openssl rand -hex 32)"
case "$ERP_PUBLIC_ORIGIN" in https://*) ;; *) die "ERP_PUBLIC_ORIGIN must start with https://" ;; esac
case "$ERP_PUBLIC_ORIGIN$ERP_TRUSTED_PROXY" in *"'"*|*[[:space:]]*) die "ERP_PUBLIC_ORIGIN and ERP_TRUSTED_PROXY must not contain quotes or spaces" ;; esac

DB_HOST="${ERP_DB_HOST:-db}"; DB_PORT="${ERP_DB_PORT:-5432}"; DB_NAME=erp
safe ERP_DB_HOST "$DB_HOST"
ERP_MODULES="${ERP_MODULES:-}"
case "$ERP_MODULES" in *[!a-z0-9_\ ]*) die "ERP_MODULES is a space separated list of module names" ;; esac

DATA=/var/lib/erp; PRIV="$DATA/private"; CFG="$PRIV/server.toml"
umask 077
mkdir -p "$PRIV" "$DATA/attachments"
chmod 700 "$PRIV"

write() { # write FILE CONTENT: mode 600 regular file, replaced atomically
  printf '%s\n' "$2" > "$1.tmp" && chmod 600 "$1.tmp" && mv "$1.tmp" "$1"
}
write "$PRIV/owner-url"   "postgres://erp_owner:$ERP_OWNER_PASSWORD@$DB_HOST:$DB_PORT/$DB_NAME"
write "$PRIV/request-url" "postgres://erp_web:$ERP_WEB_PASSWORD@$DB_HOST:$DB_PORT/$DB_NAME"
write "$PRIV/node-url"    "postgres://erp_node:$ERP_NODE_PASSWORD@$DB_HOST:$DB_PORT/$DB_NAME"
write "$PRIV/admin-password" "$ERP_ADMIN_PASSWORD"
write "$PRIV/proxy-token" "$ERP_PROXY_TOKEN"

{
  printf "database = '%s'\ndatabase_url_file = 'request-url'\nowner_database_url_file = 'owner-url'\n" "$DB_NAME"
  printf "node_database_url_file = 'node-url'\nbind = '0.0.0.0:8069'\npublic_origin = '%s'\n" "$ERP_PUBLIC_ORIGIN"
  printf "proxy_mode = 'authenticated'\ntrusted_proxies = ['%s']\nproxy_token_file = 'proxy-token'\n" "$ERP_TRUSTED_PROXY"
  printf "addons_path = ['/srv/erp/addons']\nassets_manifest = '/srv/erp/assets/manifest.json'\n"
  printf "\n[attachments]\nwrite_store = \"main\"\n[attachments.stores.main]\nkind = \"local\"\npath = \"%s/attachments\"\n" "$DATA"
  if [ -n "${ERP_MEMORY_SOFT_BYTES:-}" ]; then
    case "$ERP_MEMORY_SOFT_BYTES" in *[!0-9]*) die "ERP_MEMORY_SOFT_BYTES must be a number of bytes" ;; esac
    printf '\n[startup_limits]\n"process.memory_soft_bytes" = %s\n' "$ERP_MEMORY_SOFT_BYTES"
  fi
} > "$CFG.tmp"
chmod 600 "$CFG.tmp"; mv "$CFG.tmp" "$CFG"

if [ ! -f "$DATA/.initialised" ]; then
  [ ! -f "$DATA/.init-started" ] || die "a previous first start stopped half way and cannot be resumed safely. Remove the volumes (docker compose down -v) and start again."
  : > "$DATA/.init-started"
  demo=--without-demo; [ "${ERP_WITH_DEMO:-false}" != true ] || demo=--with-demo
  echo "erp-entrypoint: first start, initialising the database ($demo)"
  erp db init --config "$CFG" --admin-login admin --admin-password-file "$PRIV/admin-password" "$demo"
  DATABASE_URL="$(cat "$PRIV/owner-url")"; export DATABASE_URL
  if [ -n "$ERP_MODULES" ]; then
    # shellcheck disable=SC2086
    erp module install -d "$DB_NAME" $ERP_MODULES --addons-path /srv/erp/addons
  fi
  erp db publish-grants --config "$CFG"
  erp cluster login-selection publish -d "$DB_NAME" --maintenance-role erp_maint --request-role erp_web
  erp db publish-grants --config "$CFG"
  unset DATABASE_URL
  : > "$DATA/.initialised"
fi

exec erp server --config "$CFG"
