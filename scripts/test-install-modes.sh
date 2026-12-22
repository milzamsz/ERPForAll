#!/usr/bin/env bash
# SPDX-License-Identifier: MIT OR Apache-2.0
set -eu
scripts=$(cd "$(dirname "$0")" && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
# Make the prerequisite check deterministic without contacting a server.
cat > "$tmp/psql" <<'SH'
#!/bin/sh
case "$*" in
  *rolsuper*) printf '%s|%s\n' "${TEST_SERVER_MAJOR:-18}" "${TEST_SUPERUSER:-true}" ;;
  *) printf '%s\n' "${TEST_SERVER_MAJOR:-18}" ;;
esac
SH
printf '#!/bin/sh\nexit 0\n' > "$tmp/docker"
chmod +x "$tmp/docker"
chmod +x "$tmp/psql"
export PATH="$tmp:$PATH" PGUSER=installer_test
export ERPFORALL_INSTALL_UNAME_S=Linux ERPFORALL_INSTALL_UNAME_M=x86_64
command=(bash "$scripts/install.sh")
opts=(--dry-run --state-dir "$tmp/state")
"${command[@]}" --binary --tag v1.0.0-rc.1 "${opts[@]}" > "$tmp/binary"
grep -q 'verify SHA-256' "$tmp/binary"
ERPFORALL_INSTALL_UNAME_S=Darwin ERPFORALL_INSTALL_UNAME_M=arm64 \
  "${command[@]}" --binary --tag v1.0.0 "${opts[@]}" > "$tmp/mac"
grep -q 'verify SHA-256' "$tmp/mac"
for host in Linux/aarch64 Linux/arm64 Darwin/x86_64; do
  export ERPFORALL_INSTALL_UNAME_S="${host%/*}" ERPFORALL_INSTALL_UNAME_M="${host#*/}"
  "${command[@]}" --binary --tag v1.2.1 "${opts[@]}" > "$tmp/native"
  grep -q 'verify SHA-256' "$tmp/native"
  if "${command[@]}" --source "${opts[@]}" > "$tmp/error" 2>&1; then exit 1; fi
  grep -q 'use --binary' "$tmp/error"
done
export ERPFORALL_INSTALL_UNAME_S=Linux ERPFORALL_INSTALL_UNAME_M=x86_64
if grep -Eq 'cargo build|pnpm --dir' "$tmp/binary"; then exit 1; fi
"${command[@]}" --source "${opts[@]}" > "$tmp/source"
grep -q 'cargo build' "$tmp/source"
"${command[@]}" "${opts[@]}" > "$tmp/legacy"
cmp "$tmp/source" "$tmp/legacy"
test ! -e "$tmp/state"
if "${command[@]}" --binary --rebuild "${opts[@]}" > "$tmp/error" 2>&1; then exit 1; fi
grep -q 'require --source' "$tmp/error"
mkdir "$tmp/state"
printf 'SAVED_INSTALL_MODE=binary\n' > "$tmp/state/state.env"
if "${command[@]}" --source "${opts[@]}" > "$tmp/error" 2>&1; then exit 1; fi
grep -q 'belongs to a binary installation' "$tmp/error"
# A fresh external server reports its own major. An explicit major must match it.
for mode in --binary --source; do
  TEST_SERVER_MAJOR=19 "${command[@]}" "$mode" "${opts[@]}" --state-dir "$tmp/fresh" > "$tmp/out"
  grep -q 'using the local PostgreSQL 19' "$tmp/out"
done
for major in 17 18.2 019 latest '-1'; do
  if "${command[@]}" --binary --pg-version "$major" "${opts[@]}" > "$tmp/error" 2>&1; then exit 1; fi
  grep -q 'major version of 18 or later' "$tmp/error"
done
TEST_SERVER_MAJOR=19 "${command[@]}" --binary --state-dir "$tmp/fresh" --dry-run --pg-version 18 > "$tmp/out"
grep -q 'server reports 19, expected 18' "$tmp/out"
TEST_SERVER_MAJOR=17 "${command[@]}" --binary --state-dir "$tmp/fresh" --dry-run > "$tmp/out"
grep -q 'requires PostgreSQL 18 or later' "$tmp/out"
TEST_SUPERUSER=false "${command[@]}" --binary --state-dir "$tmp/fresh" --dry-run > "$tmp/out"
grep -q 'needs superuser privileges' "$tmp/out"
# A managed container defaults to 18, or uses the explicitly requested major.
PGUSER= "${command[@]}" --binary --dry-run --state-dir "$tmp/fresh" > "$tmp/out"
grep -q 'docker run postgres:18 as' "$tmp/out"
PGUSER= "${command[@]}" --source --pg-version 19 --dry-run --state-dir "$tmp/fresh" > "$tmp/out"
grep -q 'docker run postgres:19 as' "$tmp/out"
test ! -e "$tmp/fresh"
# An old external state is pinned to 18. Reuse checks the actual server and needs no superuser.
cat >> "$tmp/state/state.env" <<'STATE'
PG_MODE=local
PG_HOST=127.0.0.1
PG_PORT=5432
DATABASE_PHASE=done
STATE
mkdir "$tmp/state/private"
printf '%s\n' 'postgres://installer_test_web:demo@127.0.0.1:5432/installer_test' > "$tmp/state/private/request-url"
PGUSER= "${command[@]}" --binary "${opts[@]}" > "$tmp/out"
grep -q 'Reusing the installation' "$tmp/out"
if "${command[@]}" --binary "${opts[@]}" --pg-version 19 > "$tmp/error" 2>&1; then exit 1; fi
grep -q 'uses PostgreSQL 18' "$tmp/error"
if TEST_SERVER_MAJOR=19 "${command[@]}" --binary --state-dir "$tmp/state" > "$tmp/error" 2>&1; then exit 1; fi
grep -q 'server reports 19, expected 18' "$tmp/error"
printf 'PG_MAJOR=19\n' >> "$tmp/state/state.env"
if TEST_SERVER_MAJOR=18 "${command[@]}" --binary --state-dir "$tmp/state" > "$tmp/error" 2>&1; then exit 1; fi
grep -q 'server reports 18, expected 19' "$tmp/error"
TEST_SERVER_MAJOR=19 "${command[@]}" --binary "${opts[@]}" --pg-version 19 > "$tmp/out"
grep -q 'Reusing the installation' "$tmp/out"
# Guided setup is opt-in, and retries cannot change the initial app or demo selections.
"${command[@]}" --setup --help > "$tmp/setup"
grep -q 'Loopback manager port' "$tmp/setup"
managed=("${command[@]}" --docker --state-dir "$tmp/managed")
if "${managed[@]}" --modules 'web,--help' > "$tmp/error" 2>&1; then exit 1; fi
grep -q 'invalid module list' "$tmp/error"
mkdir "$tmp/managed"
printf '%s\n' 'erpforall-0000000000000000' > "$tmp/managed/project"
printf '%s\n' web,contacts > "$tmp/managed/modules"
printf '%s\n' demo > "$tmp/managed/data-mode"
if "${managed[@]}" --modules web,crm > "$tmp/error" 2>&1; then exit 1; fi
grep -q 'different module plan' "$tmp/error"
if "${managed[@]}" --without-demo > "$tmp/error" 2>&1; then exit 1; fi
grep -q 'different sample data policy' "$tmp/error"
echo 'Installer mode and PostgreSQL version checks passed'
