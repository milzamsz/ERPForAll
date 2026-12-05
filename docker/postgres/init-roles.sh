#!/bin/sh
# SPDX-License-Identifier: MIT OR Apache-2.0
#
# Runs once, when the PostgreSQL data volume is empty (docker-entrypoint-initdb.d). Creates the roles and the
# database exactly as docs/install.md does. Passwords come from the environment of the db service.
set -eu

for v in ERP_OWNER_PASSWORD ERP_WEB_PASSWORD ERP_NODE_PASSWORD; do
  eval "val=\${$v:-}"
  [ -n "$val" ] || { echo "init-roles: $v is not set" >&2; exit 1; }
  case "$val" in
    *[!A-Za-z0-9._~-]*) echo "init-roles: $v may only contain letters, digits and . _ ~ -" >&2; exit 1 ;;
  esac
done

psql -X -v ON_ERROR_STOP=1 -U "$POSTGRES_USER" -d postgres <<SQL
CREATE ROLE erp_owner LOGIN PASSWORD '$ERP_OWNER_PASSWORD';
CREATE ROLE erp_web   LOGIN PASSWORD '$ERP_WEB_PASSWORD'  NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION;
CREATE ROLE erp_node  LOGIN PASSWORD '$ERP_NODE_PASSWORD' NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOINHERIT;
CREATE ROLE erp_maint NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
GRANT erp_maint TO erp_owner;
CREATE DATABASE erp OWNER erp_owner;
SQL
