#!/usr/bin/env python3
"""Documentation site Markdown adapter, heading anchor AST transform,
generator slugging suppression, route mapping, and link resolution (ADR 0043).

Conforms strictly to ADR 0043 §1, §2, §4, §6.
"""

from __future__ import annotations

import importlib.util
import json
from pathlib import Path
import re
import sys
from typing import Any, Optional
from urllib.parse import urlsplit, unquote

# The schema checker is mandatory: never fall back to a second policy implementation.
_CHECKER_PATH = Path(__file__).resolve().parent / "check-doc-site.py"
_SPEC = importlib.util.spec_from_file_location("check_doc_site", _CHECKER_PATH)
if _SPEC is None or _SPEC.loader is None:
    raise ImportError(f"Cannot load documentation checker: {_CHECKER_PATH}")
_MOD = importlib.util.module_from_spec(_SPEC)
sys.modules["check_doc_site"] = _MOD
_SPEC.loader.exec_module(_MOD)
ValidationError = _MOD.ValidationError
DocSiteValidator = _MOD.DocSiteValidator
EXCLUDED_BOUNDARY_PATTERNS = _MOD.EXCLUDED_BOUNDARY_PATTERNS
extract_markdown_links = _MOD.extract_markdown_links
prose_lines = _MOD.prose_lines
FORBIDDEN_CONTENT_RE = _MOD.FORBIDDEN_CONTENT_RE


class ReleaseBannerManager:
    """Resolve release navigation exclusively against the target version inventory."""

    def __init__(self, root: Optional[Path] = None):
        self.root = (root or Path(__file__).resolve().parents[1]).resolve()

    _schemas = _MOD.Schemas()

    @staticmethod
    def _validate(lang, version, page, anchor, base):
        if lang not in ("en", "id"):
            raise ValueError("Invalid language")
        if not isinstance(version, str) or len(version) > 100 or not ReleaseBannerManager._schemas.version_re.fullmatch(version):
            raise ValueError("Invalid version")
        if not isinstance(page, str) or len(page) > 500 or not re.fullmatch(r"[a-z0-9_-]+(?:/[a-z0-9_-]+)*", page):
            raise ValueError("Invalid page ID")
        if anchor is not None and (not isinstance(anchor, str) or len(anchor) > 200 or not re.fullmatch(r"[a-z0-9][a-z0-9-]*", anchor)):
            raise ValueError("Invalid anchor")
        if not isinstance(base, str) or len(base) > 200 or not re.fullmatch(r"/(?:[a-zA-Z0-9_-]+/)*", base):
            raise ValueError("Invalid base")

    def load_releases(self, releases_path):
        p = Path(releases_path).resolve()
        if p.stat().st_size > 1_000_000:
            raise ValueError("Release data exceeds byte limit")
        return json.loads(p.read_text(encoding="utf-8"))

    def get_status_banner(self, releases_path, version, current_page_id=None, current_anchor=None, **options):
        return self.get_status_banner_from_data(self.load_releases(releases_path), version, current_page_id, current_anchor, **options)

    def get_status_banner_from_data(self, releases_data, version, current_page_id=None, current_anchor=None, *, inventories=None, lang="en", base="/"):
        self._validate(lang, version, "index" if current_page_id is None else current_page_id, current_anchor, base)
        if not isinstance(releases_data, dict) or not isinstance(releases_data.get("releases"), list) or len(releases_data["releases"]) > 1000:
            raise ValueError("Invalid releases")
        if set(releases_data) - {"schema", "latest_stable", "releases"}:
            raise ValueError("Unknown release data field")
        if "schema" in releases_data and (type(releases_data["schema"]) is not int or releases_data["schema"] != 1):
            raise ValueError("Invalid release schema")
        entries = {}
        for release in releases_data["releases"]:
            if not isinstance(release, dict):
                raise ValueError("Invalid release entry")
            if set(release) - {"version", "status", "manifest_path", "release_date", "banner_notice"}:
                raise ValueError("Unknown release entry field")
            v = release.get("version")
            self._validate(lang, v, "index", None, base)
            if v in entries or release.get("status") not in ("development", "supported", "unsupported", "lts"):
                raise ValueError("Invalid release entry")
            notice = release.get("banner_notice")
            if notice is not None and (not isinstance(notice, str) or len(notice) > 2000):
                raise ValueError("Invalid banner notice")
            entries[v] = release
        if version not in entries:
            raise ValueError(f"Unknown version: {version}")
        latest = releases_data.get("latest_stable")
        if latest is not None and (not isinstance(latest, str) or not self._schemas.stable_version_re.fullmatch(latest)):
            raise ValueError("Invalid latest stable version")
        if latest is not None and latest not in entries:
            raise ValueError(f"Unknown version: {latest}")
        if version == latest:
            return None
        target_url = None
        selected = None
        if current_page_id and inventories is not None:
            # Upgrade links select published stable supported/LTS releases, never development snapshots.
            candidates = sorted((v for v, release in entries.items() if v != "next" and "-" not in v.split("+")[0] and release["status"] in ("supported", "lts")), key=lambda v: tuple(int(x) for x in v.split("+")[0].split(".")), reverse=True)
            for candidate in candidates:
                target = self.resolve_switcher(inventories, current_page_id, current_anchor, lang, candidate, base=base)
                if target["status"] == "match":
                    selected, target_url = candidate, target["url"]
                    break
        status = entries[version]["status"]
        return {"version": version, "status": status,
                "message": entries[version].get("banner_notice") or ("Documentation reflects unreleased development." if version == "next" else f"Release {version} is {status}. Please see the latest stable documentation."),
                "latest_stable": selected or latest, "latest_stable_url": target_url}

    def resolve_switcher(self, inventory, current_page_id, current_anchor, target_lang, target_version, *, base="/"):
        from urllib.parse import quote
        self._validate(target_lang, target_version, current_page_id, current_anchor, base)
        if not isinstance(inventory, dict):
            raise ValueError("Invalid inventories")
        versions = inventory.get("versions")
        if versions is None and inventory.get("version") == target_version:
            versions = {target_version: inventory}
        if not isinstance(versions, dict) or target_version not in versions:
            raise ValueError(f"Unknown version: {target_version}")
        target = versions[target_version]
        if not isinstance(target, dict) or not isinstance(target.get("pages"), dict) or len(target["pages"]) > 10000:
            raise ValueError("Invalid target inventory")
        if not isinstance(target.get("aliases", {}), dict):
            raise ValueError("Invalid page aliases")
        page = target.get("aliases", {}).get(current_page_id, current_page_id)
        self._validate(target_lang, target_version, page, current_anchor, base)
        locales = target["pages"].get(page, {})
        if not isinstance(locales, dict):
            raise ValueError("Invalid target page locales")
        entry = locales.get(target_lang)
        prefix = f"{base}{target_lang}/{target_version}/"
        if entry is None:
            return {"status": "page_missing", "url": f"{prefix}unavailable/?page={quote(current_page_id, safe='')}", "notice_required": True}
        if not isinstance(entry, dict) or not isinstance(entry.get("anchors"), list) or len(entry["anchors"]) > 10000:
            raise ValueError("Invalid target page")
        for declared_anchor in entry["anchors"]:
            self._validate(target_lang, target_version, page, declared_anchor, base)
        aliases = entry.get("anchor_aliases", {})
        if not isinstance(aliases, dict) or len(aliases) > 10000:
            raise ValueError("Invalid anchor aliases")
        for old_anchor, new_anchor in aliases.items():
            if not isinstance(new_anchor, str):
                raise ValueError("Invalid anchor aliases")
            self._validate(target_lang, target_version, page, old_anchor, base)
            self._validate(target_lang, target_version, page, new_anchor, base)
            if new_anchor not in entry["anchors"]:
                raise ValueError("Invalid anchor alias target")
        anchor = aliases.get(current_anchor, current_anchor)
        self._validate(target_lang, target_version, page, anchor, base)
        url = f"{prefix}{page}/"
        if anchor and anchor not in entry["anchors"]:
            return {"status": "anchor_missing", "url": f"{url}?missing_anchor={quote(current_anchor, safe='')}", "notice_required": True}
        return {"status": "match", "url": url + (f"#{anchor}" if anchor else ""), "notice_required": False}

class AdapterValidationError(Exception):
    """Structured adapter diagnostics; invalid publication input never yields an inventory."""
    def __init__(self, errors):
        self.errors = errors
        super().__init__('\n'.join(str(error) for error in errors))


class DocAdapter:
    """Manifest-backed routes, validation and source-fidelity Markdown exports."""
    def __init__(self, root: Optional[Path] = None):
        self.root = (root or Path(__file__).resolve().parent.parent).resolve()
        self.banner_manager = ReleaseBannerManager(self.root)
        self.validator = DocSiteValidator(root=self.root, allow_empty_sources=True)

    def map_source_to_page_id(self, source_path):
        full = (self.root / source_path).resolve()
        if not full.is_relative_to(self.root):
            raise AdapterValidationError([ValidationError('ERR_PUBLICATION_BOUNDARY', str(source_path), 'Source resolves outside repository root')])
        rel = full.relative_to(self.root).as_posix()
        if full.is_file():
            fm, _, errors = self.validator.validate_file(full)
            if errors:
                raise AdapterValidationError(errors)
            return fm['id'], fm['audience'], fm['kind']
        rules = [
            (r'docs/adr/(\d{4}-[a-z0-9-]+)\.md', 'developer/adr/', 'developer', 'adr'),
            (r'docs/specs/([a-z0-9_-]+/[a-z0-9_-]+)\.md', 'developer/specs/', 'developer', 'spec'),
            (r'docs/i18n/id/user/([a-z0-9/-]+)\.md', 'user/', 'functional', 'task'),
            (r'docs/user/([a-z0-9/-]+)\.md', 'user/', 'functional', 'task'),
        ]
        for pattern, prefix, audience, kind in rules:
            match = re.fullmatch(pattern, rel)
            if match:
                return prefix + match[1], audience, kind
        raise AdapterValidationError([ValidationError('ERR_UNMAPPED_SOURCE', rel, 'Source has no declared front matter or deterministic publication mapping')])

    def canonical_html_url(self, lang, version, page_id, anchor=None):
        return f'/{lang}/{version}/{page_id}/' + (f'#{anchor}' if anchor else '')

    def canonical_md_url(self, lang, version, page_id, anchor=None):
        return f'/{lang}/{version}/{page_id}.md' + (f'#{anchor}' if anchor else '')

    def build_manifest_inventory(self, manifest_path):
        path = Path(manifest_path).resolve()
        errors = self.validator.validate_manifest(path)
        if errors:
            raise AdapterValidationError(errors)
        manifest = json.loads(path.read_text(encoding='utf-8'))
        version = manifest['version']
        pages, file_to_page = {}, {}
        aliases = dict(manifest.get('page_aliases', {}))
        anchor_aliases = manifest.get('anchor_aliases', {})
        for source in manifest['sources']:
            full = (self.root / source).resolve()
            rel = full.relative_to(self.root).as_posix()
            fm, body, errors = self.validator.validate_file(full)
            if errors:
                raise AdapterValidationError(errors)
            anchors, errors = self.validator.extract_and_validate_anchors(body, rel)
            if errors:
                raise AdapterValidationError(errors)
            page_id, lang = fm['id'], fm['lang']
            pages.setdefault(page_id, {})[lang] = {
                'page_id': page_id, 'lang': lang, 'version': version,
                'title': fm['title'], 'description': fm['description'],
                'anchors': anchors, 'anchor_aliases': anchor_aliases.get(page_id, {}),
                'source_file': rel, 'html_url': self.canonical_html_url(lang, version, page_id),
                'md_url': self.canonical_md_url(lang, version, page_id),
            }
            file_to_page[rel] = (page_id, lang)
            for alias in fm.get('aliases', []):
                aliases[alias] = page_id
        return {'version': version, 'manifest_path': str(path), 'pages': pages,
                'file_to_page': file_to_page, 'aliases': aliases, 'anchor_aliases': anchor_aliases}

    def resolve_internal_link(self, source_file, link_target, inventory, lang='en', version='next'):
        return _MOD.resolve_internal_link(self.root, source_file, link_target, inventory, lang, version)

    def validate_rendered_html(self, html_str, expected_anchors=None, file_path='rendered.html'):
        return self.validator.validate_rendered_html(html_str, expected_anchors, file_path)

    def export_markdown(self, manifest_path, out_dir, target_version=None):
        if target_version is not None and (not isinstance(target_version, str) or len(target_version) > 100 or not self.validator.schemas.version_re.fullmatch(target_version)):
            return [], [ValidationError('ERR_INVALID_VERSION', str(manifest_path), f"Invalid target version '{target_version}': expected SemVer or next")]
        try:
            inventory = self.build_manifest_inventory(manifest_path)
        except AdapterValidationError as error:
            return [], error.errors
        version = target_version or inventory['version']
        out_root = Path(out_dir).resolve()
        pending, errors, assets = [], [], {}
        asset_bytes = 0
        for locales in inventory['pages'].values():
            for entry in locales.values():
                source = self.root / entry['source_file']
                if not source.is_file():
                    errors.append(ValidationError('ERR_FILE_NOT_FOUND', entry['source_file'], f'Export source missing: {source}'))
                    continue
                content = source.read_text(encoding='utf-8').replace('\r\n', '\n').replace('\r', '\n')
                closing = re.search(r'^---[ \t]*$', content[3:], re.MULTILINE)
                body_start = closing.end() + 3
                frontmatter, body = content[:body_start], content[body_start:]
                frontmatter = re.sub(r'(^version:[ \t]*)[^\n]+', lambda m: m[1] + version, frontmatter, flags=re.MULTILINE)
                replacements = []
                for link in _MOD.extract_markdown_links(body):
                    _, url, link_errors = self.resolve_internal_link(entry['source_file'], link.target, inventory, entry['lang'], version)
                    errors.extend(link_errors)
                    if url is not None:
                        replacements.append((link.start, link.end, url))
                        parsed = urlsplit(link.target)
                        if not parsed.scheme and not parsed.netloc and '/assets/' in url:
                            asset_path = unquote(parsed.path)
                            asset = ((self.root / asset_path.lstrip('/')) if asset_path.startswith('/') else (source.parent / asset_path)).resolve()
                            rel = asset.relative_to(self.root)
                            asset_dest = (out_root / entry['lang'] / version / 'assets' / rel).resolve()
                            if not asset_dest.is_relative_to(out_root):
                                errors.append(ValidationError('ERR_PUBLICATION_BOUNDARY', str(asset_dest), 'Asset destination escapes output root'))
                            elif asset_dest not in assets:
                                asset_bytes += asset.stat().st_size
                                if asset_bytes > 32 * 1024 * 1024:
                                    errors.append(ValidationError('ERR_ASSET_BUDGET', str(asset_dest), 'Export assets exceed 32 MiB budget'))
                                else:
                                    assets[asset_dest] = asset

                for start, end, url in reversed(replacements):
                    body = body[:start] + url + body[end:]
                # Rustdoc test attributes are not language identifiers for syntax highlighting.
                body = re.sub(r"^(```)rust,(ignore|no_run|compile_fail)$", r"\1rust", body, flags=re.M)
                destination = (out_root / entry['lang'] / version / (entry['page_id'] + '.md')).resolve()
                if not destination.is_relative_to(out_root):
                    errors.append(ValidationError('ERR_PUBLICATION_BOUNDARY', str(destination), 'Export destination escapes output root'))
                    continue
                pending.append((destination, frontmatter + body))
        if errors:
            return [], errors
        for destination, asset in assets.items():
            destination.parent.mkdir(parents=True, exist_ok=True)
            destination.write_bytes(asset.read_bytes())
        for destination, content in pending:
            destination.parent.mkdir(parents=True, exist_ok=True)
            destination.write_bytes(content.encode('utf-8'))
        return [destination for destination, _ in pending], []

def main() -> int:
    import argparse

    parser = argparse.ArgumentParser(description="ERPForAll Documentation Site Adapter (ADR 0043)")
    parser.add_argument("--manifest", help="Path to docs/manifest.json")
    parser.add_argument("--export-markdown", help="Export canonical Markdown to directory")
    verify = parser.add_mutually_exclusive_group()
    verify.add_argument("--verify-rendered-site", help="Verify versioned HTML in all locales beneath the site dist directory")
    verify.add_argument("--verify-rendered-html", help="Verify rendered HTML headings against ADR 0043 §6 contract")
    parser.add_argument("--guide-anchors", type=Path, help="Additional repository guide routes and anchors")
    parser.add_argument("--version", default="next", help="Target release version")

    args = parser.parse_args()
    adapter = DocAdapter()

    rendered = args.verify_rendered_site or args.verify_rendered_html
    if rendered:
        guides = json.loads(args.guide_anchors.read_text()) if args.guide_anchors else {}
        errors = adapter.validator.validate_rendered_paths(
            rendered, args.manifest, site_dist=bool(args.verify_rendered_site), guides=guides)
        if errors:
            for e in errors:
                print(str(e), file=sys.stderr)
            return 1
        print("verify-rendered-html: OK")
        return 0

    if args.export_markdown and args.manifest:
        exported, errors = adapter.export_markdown(args.manifest, args.export_markdown, target_version=args.version)
        if errors:
            for e in errors:
                print(str(e), file=sys.stderr)
            return 1
        print(f"export-markdown: OK ({len(exported)} files exported)")
        return 0

    if args.manifest:
        try:
            inventory = adapter.build_manifest_inventory(args.manifest)
        except AdapterValidationError as error:
            for diagnostic in error.errors:
                print(str(diagnostic), file=sys.stderr)
            return 1
        print(f"manifest: OK ({len(inventory['pages'])} pages loaded)")
        return 0

    parser.print_help()
    return 0


if __name__ == "__main__":
    sys.exit(main())
