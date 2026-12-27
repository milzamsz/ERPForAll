#!/usr/bin/env bash
# SPDX-License-Identifier: MIT OR Apache-2.0
# Can an attachment that was saved lose its file? Checks AttachmentCleanup.tla with TLC, about half a minute.
#
#   formal/attachment-cleanup/check.sh [directory for TLC's output]
#
# Every case below has the result that was recorded for it; any other result is an error (exit 1). Needs Java 11 or later on the
# PATH or in JAVA_HOME. TLC is fetched once into ~/.erpforall/toolchain (override: ERPFORALL_TOOLCHAIN) and its SHA-256 checked.
set -euo pipefail

VERSION=1.7.4
SHA256=936a262061c914694dfd669a543be24573c45d5aa0ff20a8b96b23d01e050e88
JAR="${ERPFORALL_TOOLCHAIN:-$HOME/.erpforall/toolchain}/tla2tools-$VERSION.jar"

die() { echo "attachment-cleanup: $*" >&2; exit 2; }
sha256_of() { if command -v sha256sum > /dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1; }

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
out="${1:-$work}"
mkdir -p "$out"
out="$(cd "$out" && pwd)"
cd "$(dirname "${BASH_SOURCE[0]}")"

java="${JAVA_HOME:+$JAVA_HOME/bin/}java"
"$java" -version > /dev/null 2>&1 || die "Java 11 or later is needed on the PATH or in JAVA_HOME"
if [ ! -f "$JAR" ]; then
  mkdir -p "$(dirname "$JAR")"
  curl -fsSL --retry 2 --max-time 120 -o "$work/tlc.jar" "https://github.com/tlaplus/tlaplus/releases/download/v$VERSION/tla2tools.jar" || die "TLC could not be downloaded"
  [ "$(sha256_of "$work/tlc.jar")" = "$SHA256" ] || die "the downloaded TLC does not have the pinned SHA-256"
  mv "$work/tlc.jar" "$JAR"
fi
[ "$(sha256_of "$JAR")" = "$SHA256" ] || die "$JAR does not have the pinned SHA-256; remove it to fetch it again"

wrong=0
# check <case> <recorded result: "holds" or the property that fails> <what that means>
check() {
  local status=0 got
  "$java" -XX:+UseParallelGC -Djava.io.tmpdir="$work" -cp "$JAR" tlc2.TLC -workers auto -metadir "$work/$1" \
    -config "$1.cfg" AttachmentCleanup.tla > "$out/$1.out" 2>&1 || status=$?
  case $status in
    0) got=holds ;;
    12) got="$(sed -n 's/^Error: Invariant \(.*\) is violated.*/\1/p' "$out/$1.out")" ;;
    *) got="TLC stopped with exit code $status" ;;
  esac
  if [ "$got" = "$2" ]; then echo "$3"; else
    wrong=1
    echo "DIFFERENT: $1.cfg gives \"$got\", recorded is \"$2\". TLC's output:"
    cat "$out/$1.out"
  fi
}

check holds holds "ok   holds: no order of the steps loses a saved file"
check late-delete holds "ok   late-delete: nor does a delete request that the store carries out after its sweep has ended"
if [ $wrong = 1 ]; then
  echo "The other cases were not run: while these fail, the others fail for the same reason and prove nothing."
  exit 1
fi
check address-used-again SavedFileIsThere "ok   address-used-again: the check notices when an object gets an address that a sweep has worked on"
check no-row-lock SavedFileIsThere "ok   no-row-lock: the check notices when link.rs takes no FOR KEY SHARE"
check delete-after-commit EveryObjectIsKnown "ok   delete-after-commit: the check notices when the object goes after the commit and can be left behind"
exit $wrong
