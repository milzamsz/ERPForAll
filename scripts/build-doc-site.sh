#!/usr/bin/env bash
# Build the documentation site from docs/manifest.json (ADR 0043; DOC.SITE.PUBLISH-NEXT).
#
#   DOC_SITE_BASE=/ERPForAll DOC_SITE_URL=https://indoerp.github.io scripts/build-doc-site.sh
#
#   DOC_SITE_BASE  URL path the site is served under: "/" (default) or "/name" or "/a/b" (no trailing slash)
#   DOC_SITE_URL   origin the canonical links use, https://host[:port], required (no default: a wrong host
#                  would be baked into every canonical link)
#
# Steps: validate the manifest -> export the published pages to site/.generated/ -> astro build into
# site/dist/ -> search index -> verify the rendered headings -> check every root-absolute URL honours the base.
# Needs python3, and Node + pnpm from `eval "$(scripts/web-toolchain.sh env)"` with `pnpm install` done in site/.
# Every missing prerequisite or failed check stops the build with a nonzero exit.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SITE="$ROOT/site"
GEN="$SITE/.generated"
DIST="$SITE/dist"
BASE="${DOC_SITE_BASE:-/}"
URL="${DOC_SITE_URL:-}"
MANIFEST="docs/manifest.json"

die() { echo "build-doc-site: $*" >&2; exit 1; }

[[ "$BASE" =~ ^/([A-Za-z0-9_-]+(/[A-Za-z0-9_-]+)*)?$ ]] \
  || die "DOC_SITE_BASE='$BASE' is invalid: use / or a path like /documentation (letters, digits, - and _; no trailing slash)"
[[ "$URL" =~ ^https://[a-z0-9.-]+(:[0-9]+)?$ ]] \
  || die "DOC_SITE_URL='$URL' is invalid: set it to the site origin, e.g. https://indoerp.github.io"
for tool in python3 node pnpm; do
  command -v "$tool" >/dev/null 2>&1 || die "$tool not found (run: eval \"\$(scripts/web-toolchain.sh env)\")"
done
(cd "$ROOT" && scripts/web-toolchain.sh check >/dev/null) || die "pinned Node/pnpm toolchain missing (scripts/web-toolchain.sh install)"
[[ -x "$SITE/node_modules/.bin/astro" ]] || die "site dependencies missing (run: cd site && pnpm install --frozen-lockfile)"

cd "$ROOT"
echo "== validate manifest"
python3 -I scripts/doc_adapter.py --manifest "$MANIFEST"

echo "== export published pages"
# The content cache is keyed by page text, not by plugin or config, so a stale one would hide a changed link rewrite.
rm -rf "$GEN" "$DIST" "$SITE/.astro" "$SITE/node_modules/.astro"
mkdir -p "$GEN/content/docs"
python3 -I scripts/doc_adapter.py --manifest "$MANIFEST" --export-markdown "$GEN/content/docs" --version next
python3 -I scripts/doc_site_assemble.py landing --manifest "$MANIFEST" --generated "$GEN" \
  --navigation docs/site-navigation.json --base "$BASE"
# Serve exported non-Markdown assets (images/PDFs) from public/ at /<lang>/<version>/assets/...
for locale in en id; do
  if [[ -d "$GEN/content/docs/$locale/next/assets" ]]; then
    mkdir -p "$GEN/public/$locale/next"
    mv "$GEN/content/docs/$locale/next/assets" "$GEN/public/$locale/next/assets"
  fi
done
# Starlight reads src/content/docs; point it at the generated tree (gitignored link).
mkdir -p "$SITE/src/content"
if [[ -L "$SITE/src/content/docs" ]]; then
  unlink "$SITE/src/content/docs"
elif [[ -e "$SITE/src/content/docs" ]]; then
  die "site/src/content/docs must be the generated symlink"
fi
ln -s ../../.generated/content/docs "$SITE/src/content/docs"

echo "== astro build (base $BASE, site $URL)"
(cd "$SITE" && DOC_SITE_GENERATED=1 DOC_SITE_BASE="$BASE" DOC_SITE_URL="$URL" ASTRO_TELEMETRY_DISABLED=1 pnpm exec astro build)

echo "== search index"
python3 -I scripts/build_doc_search.py --docs-dir "$GEN/content/docs" --out-dir "$DIST/search" --version next --lang published

echo "== verify rendered headings"
python3 -I scripts/doc_adapter.py --manifest "$MANIFEST" --verify-rendered-site "$DIST" --guide-anchors "$GEN/anchors.json"

echo "== check base-path URLs"
python3 -I scripts/doc_site_assemble.py check-dist --dist "$DIST" --base "$BASE" --site-url "$URL"

echo "build-doc-site: OK -> $DIST (base $BASE)"
