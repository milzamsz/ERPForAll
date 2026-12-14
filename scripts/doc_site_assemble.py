#!/usr/bin/env python3
"""Assemble and check the documentation site build (DOC.SITE.PUBLISH-NEXT, ADR 0043 §1).

  doc_site_assemble.py landing  --manifest M --generated DIR --navigation N --base B
                                                              write the landing page and public/releases.json
  doc_site_assemble.py check-dist --dist DIR --base /documentation --site-url URL

`landing` reads the validated manifest inventory and docs/site-navigation.json: every published page must be in
exactly one navigation group. The public repository guides are added from tracked Markdown files.
`check-dist` fails when a built page has a root-absolute href/src that ignores the deployment base, a link or
asset with no file in the build, or a canonical URL that is not under the site URL and base.

Licence: MIT OR Apache-2.0
"""

from __future__ import annotations

import argparse
import html
import importlib.util
import json
from html.parser import HTMLParser
from pathlib import Path
import re
import shutil
import subprocess
import sys
from urllib.parse import quote, unquote, urlsplit

_SPEC = importlib.util.spec_from_file_location("doc_adapter", Path(__file__).resolve().parent / "doc_adapter.py")
ADAPTER = importlib.util.module_from_spec(_SPEC)
sys.modules["doc_adapter"] = ADAPTER
_SPEC.loader.exec_module(ADAPTER)

BASE_RE = re.compile(r"^/(?:[A-Za-z0-9_-]+(?:/[A-Za-z0-9_-]+)*)?$")
URL_RE = re.compile(r"^https://[a-z0-9.-]+(?::\d+)?$")


def die(message: str) -> int:
    print(f"doc_site_assemble: {message}", file=sys.stderr)
    return 1


NAV_ID_RE = re.compile(r"^[a-z0-9][a-z0-9-]*$")


def load_navigation(path: Path, pages: dict) -> tuple[dict | None, list[str]]:
    """Read docs/site-navigation.json and check it against the published pages.

    Every published page must sit in exactly one group, every listed page must be published, and every label is a
    non-empty string. Returns (navigation, errors); errors is empty when the file can be used.
    """
    try:
        nav = json.loads(Path(path).read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        return None, [f"{path}: cannot read navigation: {error}"]
    errors: list[str] = []
    if not isinstance(nav, dict) or nav.get("schema") != 1:
        return None, [f"{path}: schema must be 1"]
    if set(nav) - {"schema", "comment", "start", "groups"}:
        errors.append(f"{path}: unknown keys {sorted(set(nav) - {'schema', 'comment', 'start', 'groups'})}")
    groups, start = nav.get("groups"), nav.get("start")
    if not isinstance(groups, list) or not groups:
        return None, errors + [f"{path}: groups must be a non-empty list"]
    if not isinstance(start, list) or not 1 <= len(start) <= 6:
        return None, errors + [f"{path}: start must list 1 to 6 pages"]

    def text(value, where):
        if not isinstance(value, str) or not value.strip() or len(value) > 200:
            errors.append(f"{path}: {where} must be a non-empty string of at most 200 characters")

    placed: dict[str, str] = {}
    group_ids: set[str] = set()
    for g, group in enumerate(groups):
        where = f"groups[{g}]"
        if not isinstance(group, dict) or set(group) != {"id", "label", "description", "items"}:
            errors.append(f"{path}: {where} needs exactly id, label, description and items")
            continue
        if not isinstance(group["id"], str) or not NAV_ID_RE.fullmatch(group["id"]) or group["id"] in group_ids:
            errors.append(f"{path}: {where}.id {group['id']!r} must be a unique lowercase anchor")
        group_ids.add(group["id"])
        text(group["label"], f"{where}.label")
        text(group["description"], f"{where}.description")
        if not isinstance(group["items"], list) or not group["items"]:
            errors.append(f"{path}: {where}.items must be a non-empty list")
            continue
        for i, item in enumerate(group["items"]):
            iw = f"{where}.items[{i}]"
            if not isinstance(item, dict) or set(item) != {"page", "label"}:
                errors.append(f"{path}: {iw} needs exactly page and label")
                continue
            text(item["label"], f"{iw}.label")
            page = item["page"]
            if page not in pages:
                errors.append(f"{path}: {iw}.page {page!r} is not a published page")
            elif page in placed:
                errors.append(f"{path}: {iw}.page {page!r} is already in group {placed[page]!r}")
            else:
                placed[page] = group["id"]
    for i, item in enumerate(start):
        iw = f"start[{i}]"
        if not isinstance(item, dict) or set(item) != {"page", "label", "summary"}:
            errors.append(f"{path}: {iw} needs exactly page, label and summary")
            continue
        text(item["label"], f"{iw}.label")
        text(item["summary"], f"{iw}.summary")
        if item["page"] not in pages:
            errors.append(f"{path}: {iw}.page {item['page']!r} is not a published page")
    for page in sorted(set(pages) - set(placed)):
        errors.append(f"{path}: published page {page!r} is in no navigation group")
    return (nav if not errors else None), errors


GUIDE_START = "guides/install"
REPO = "https://github.com/IndoERP/ERPForAll"
# Keep internal instructions, fixtures and vendored documentation outside the published routes.
GUIDE_PATTERNS = (
    "README.md", "CONTRIBUTING.md", "SECURITY.md", "docs/*.md", "docs/benchmarks/*.md",
    "docs/showcase/README.md", "addons/README.md", "addons/*/README.md", "addons/*/docs/*.md",
    "integrations/*/README.md", "optional-assets/*/README.md", "scripts/benchmarks/*/README.md",
    "crates/*/locales/README.md", "web/packages/*/README.md", "web/scripts/*.md",
)
GUIDE_NAMES = {
    "README.md": "overview", "docs/README.md": "documentation", "addons/README.md": "catalog",
    "docs/showcase/README.md": "screenshots",
}


def guide_routes(files):
    routes = {}
    for path in files:
        if path.suffix != ".md" or not any(path.match(pattern) and len(path.parts) == len(Path(pattern).parts) for pattern in GUIDE_PATTERNS):
            continue
        name = path.as_posix()
        if any(name.startswith(prefix) for prefix in ADAPTER.EXCLUDED_BOUNDARY_PATTERNS):
            continue
        default = name.removeprefix("docs/").removesuffix(".md").removesuffix("/README")
        slug = re.sub(r"[^a-z0-9/-]+", "-", GUIDE_NAMES.get(name, default).lower())
        routes[path] = f"guides/{slug}"
    if len(set(routes.values())) != len(routes):
        raise ValueError("Duplicate guide routes, assign a unique name in GUIDE_NAMES")
    return routes


def export_guides(generated, version, pages, nav):
    tracked = subprocess.check_output(["git", "ls-files", "-z"]).decode().split("\0")
    files = {Path(p) for p in tracked if p}
    routes = guide_routes(sorted(files))
    groups = [
        ("essentials", "Start using ERPForAll", "Install, explore and operate a workspace.",
         "overview documentation install docker-image workspace operating-procedures catalog screenshots feature-settings release-v1"),
        ("teams", "Business applications", "Team workflows, from customer service to production planning.",
         "helpdesk email-marketing manufacturing product-bundles documents-and-sign workforce hr-attendance payroll timesheets expenses analytic-dimensions purchase-budget-reservations purchase-payment-status"),
        ("engineering", "Build and deploy", "Deploy a server or extend the framework.",
         "deployment development automation developer-technical-inspector contributing security self-hosted-ci"),
    ]
    anchors = {}
    for path, slug in routes.items():
        if path.is_symlink() or not path.resolve().is_relative_to(Path.cwd()):
            raise ValueError(f"Unsafe guide path: {path}")
        body = path.read_text(encoding="utf-8")
        if ADAPTER.FORBIDDEN_CONTENT_RE.search(body):
            raise ValueError(f"Publication check failed for {path}")
        # The site already supplies a header, logo and navigation.
        if path == Path("README.md"):
            body = body.replace('<a href="docs/README.md">', f'<a href="/en/{version}/guides/documentation/">')
            body = re.sub(r"(?s)<p[^>]*>\s*<picture>.*?</picture>\s*</p>", "", body)
            body = re.sub(r"<h3[^>]*>(.*?)</h3>", r"**\1**", body)
        for link in reversed(ADAPTER.extract_markdown_links(body)):
            target = urlsplit(link.target)
            if target.netloc or target.scheme or not target.path:
                continue
            file = (path.parent / unquote(target.path)).resolve().relative_to(Path.cwd())
            if file in routes:
                url = f"/en/{version}/{routes[file]}/"
            elif file in files and file.suffix.lower() in {".jpg", ".jpeg", ".webp", ".png", ".svg", ".gif", ".pdf", ".mp4"}:
                dest = generated / "public" / "media" / file
                dest.parent.mkdir(exist_ok=True, parents=True)
                shutil.copyfile(file, dest)
                url = "/media/" + quote(file.as_posix())
            elif file in files or any(file in p.parents for p in files):
                kind = "blob" if file in files else "tree"
                url = f"{REPO}/{kind}/main/{quote(file.as_posix())}"
            else:
                raise ValueError(f"{path}:{link.line}: unresolved link {link.target}")
            body = body[:link.start] + url + link.target[len(target.path):] + body[link.end:]
        title = "ERPForAll" if path == Path("README.md") else path.stem
        lines = body.splitlines(keepends=True)
        ids = []
        topics = []
        for number, line in ADAPTER.prose_lines(body):
            if line.startswith("# ") and title == path.stem:
                title = line[2:].strip()
            if re.match(r"^#{2,3} +", line):
                base = re.sub(r"[^a-z0-9 -]", "", line.lower()).strip().replace(" ", "-")
                anchor = base or "section"
                i = 1
                while anchor in ids:
                    anchor = f"{base}-{i}"
                    i += 1
                ids.append(anchor)
                topics.append(line.lstrip("# ").strip())
                lines[number-1] = f'<a id="{anchor}"></a>\n' + line
        anchors[f"/en/{version}/{slug}/index.html"] = ids
        meta = {"id": slug, "title": title, "lang": "en", "version": version, "module": "guides"}
        meta["description"] = (title + ". " + " · ".join(topics[:4])).strip()[:220]
        out = generated / "content/docs/en" / version / (slug + ".md")
        out.parent.mkdir(exist_ok=True, parents=True)
        header = "".join(f"{k}: {json.dumps(v, ensure_ascii=False)}\n" for k, v in meta.items())
        out.write_text("---\n" + header + "---\n" + "".join(lines), encoding="utf-8")
        pages[slug] = meta
    remaining = set(routes.values())
    sections = []

    def section(key, label, summary, items):
        sections.append({"id": key, "label": label, "description": summary,
                         "items": [{"page": slug, "label": pages[slug]["title"]} for slug in items]})
        remaining.difference_update(items)

    for key, label, summary, names in groups:
        section(key, label, summary, ["guides/" + name for name in names.split() if "guides/" + name in remaining])
    section("extensions", "Addons and integrations", "Configuration and integration guides.",
            sorted(x for x in remaining if x.startswith(("guides/addons/", "guides/integrations/", "guides/optional-assets/"))))
    section("technical-notes", "Technical notes and benchmarks", "Implementation notes, reviews and measurements.", sorted(remaining))
    nav["groups"] = [g for g in sections if g["items"]] + nav["groups"]
    (generated / "anchors.json").write_text(json.dumps(anchors))
    (generated / "navigation.json").write_text(json.dumps(nav))



def landing_markdown(nav: dict, pages: dict, version: str, base: str) -> str:
    """The landing page: a hero, the numbered start path and every group with its pages."""
    if GUIDE_START not in pages:
        raise ValueError(f"landing: the hero guide page {GUIDE_START} is not published")
    prefix = "" if base == "/" else base
    esc = html.escape

    def route(page_id: str) -> str:
        return f"/en/{version}/{page_id}/"

    q = json.dumps  # a JSON string is a valid double-quoted YAML scalar
    lines = [
        "---",
        f"title: {q('ERPForAll Documentation')}",
        f"description: {q('Install ERPForAll, run daily operations, and build addons.')}",
        "template: splash",
        "hero:",
        f"  title: {q('ERPForAll documentation')}",
        f"  tagline: {q('Choose your apps, set up a company and follow everyday work from the first quotation to the financial reports.')}",
        "  actions:",
        f"    - text: {q('Install ERPForAll')}",
        f"      link: {q(prefix + route(GUIDE_START))}",
        "      variant: primary",
        f"    - text: {q('Explore the workspace')}",
        f"      link: {q(prefix + route('guides/workspace'))}",
        "      variant: minimal",
        "---",
        "",
        f'<p class="landing-status">You are reading the <strong>{esc(version)}</strong> documentation. It describes '
        'the main branch. <a href="/id/next/user/operations-guide/">Panduan pengguna Bahasa Indonesia</a></p>',
        "",
        '<a id="start-here"></a>',
        "## Start here",
        "",
        '<ol class="landing-steps">',
    ]
    for item in [
        {"page": "guides/documentation", "label": "Find a guide", "summary": "Browse current instructions by team and task."},
        {"page": "guides/catalog", "label": "Choose your addons", "summary": "Compare applications, dependencies and automatic integrations."},
        *nav["start"],
    ]:
        lines.append(
            f'<li><a href="{route(item["page"])}"><span class="landing-step-title">{esc(item["label"])}</span>'
            f'<span class="landing-step-summary">{esc(item["summary"])}</span></a></li>')
    lines += ["</ol>", "", '<a id="browse"></a>', "## Browse by topic", "", '<div class="landing-groups">', ""]
    for group in nav["groups"]:
        lines += [f'<section class="landing-group" aria-labelledby="{group["id"]}">',
                  f'<a id="{group["id"]}"></a>', f'<h3>{esc(group["label"])}</h3>',
                  f'<p>{esc(group["description"])}</p>', "<ul>"]
        for item in group["items"]:
            lines.append(f'<li><a href="{route(item["page"])}">{esc(pages[item["page"]]["title"])}</a></li>')
        lines += ["</ul>", "</section>", ""]
    lines += ["</div>", ""]
    return "\n".join(lines)


def landing(manifest_path: Path, generated: Path, navigation: Path, base: str) -> int:
    if not BASE_RE.fullmatch(base):
        return die(f"invalid base {base!r}")
    adapter = ADAPTER.DocAdapter()
    try:
        inventory = adapter.build_manifest_inventory(manifest_path)
    except ADAPTER.AdapterValidationError as error:
        for diagnostic in error.errors:
            print(str(diagnostic), file=sys.stderr)
        return 1
    version = inventory["version"]
    pages: dict[str, dict] = {}
    for page_id, locales in sorted(inventory["pages"].items()):
        entry = locales.get("en")
        if entry is None:
            return die(f"page {page_id} has no English source; the landing page lists English pages only")
        pages[page_id] = entry
    if not pages:
        return die("the manifest publishes no pages")
    nav, errors = load_navigation(navigation, pages)
    if errors:
        for error in errors:
            print(f"doc_site_assemble: {error}", file=sys.stderr)
        return 1
    export_guides(generated, version, pages, nav)
    target = generated / "content" / "docs" / "en"
    target.mkdir(parents=True, exist_ok=True)
    (target / "index.md").write_text(landing_markdown(nav, pages, version, base), encoding="utf-8")
    public = generated / "public"
    public.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(Path(manifest_path).resolve().parent / "releases.json", public / "releases.json")
    shutil.copyfile(Path(__file__).resolve().parent.parent / "site" / "static" / "favicon.svg", public / "favicon.svg")
    print(f"landing: OK ({len(pages)} pages in {len(nav['groups'])} groups)")
    return 0


class LinkParser(HTMLParser):
    def __init__(self):
        super().__init__(convert_charrefs=True)
        self.urls: list[tuple[str, str]] = []
        self.canonical: str | None = None

    def handle_starttag(self, tag, attrs):
        a = dict(attrs)
        for name in ("href", "src", "action", "poster"):
            if a.get(name):
                self.urls.append((name, a[name]))
        if tag == "link" and a.get("rel") == "canonical":
            self.canonical = a.get("href")


def check_dist(dist: Path, base: str, site_url: str) -> int:
    if not BASE_RE.fullmatch(base):
        return die(f"invalid base {base!r}")
    if not dist.is_dir():
        return die(f"dist not found: {dist}")
    prefix = "" if base == "/" else base
    pages = sorted(dist.rglob("*.html"))
    if not pages:
        return die(f"no HTML in {dist}")
    errors, checked = [], 0
    for page in pages:
        parser = LinkParser()
        parser.feed(page.read_text(encoding="utf-8"))
        rel = page.relative_to(dist).as_posix()
        for name, url in parser.urls:
            parts = urlsplit(url)
            if parts.scheme or parts.netloc or not url.startswith("/"):
                continue
            checked += 1
            if prefix and not (parts.path == prefix or parts.path.startswith(prefix + "/")):
                errors.append(f"{rel}: root-absolute {name}={url!r} ignores the base {base}")
                continue
            path = unquote(parts.path[len(prefix):] if prefix else parts.path).lstrip("/")
            if not path or path.endswith("/"):
                path += "index.html"
            if not (dist / path).is_file() and not (dist / path / "index.html").is_file():
                errors.append(f"{rel}: {name}={url!r} has no file in dist")
        if parser.canonical is not None:
            want = site_url.rstrip("/") + prefix + "/"
            if not parser.canonical.startswith(want):
                errors.append(f"{rel}: canonical {parser.canonical!r} is not under {want}")
    if not (dist / "releases.json").is_file():
        errors.append("releases.json missing from dist root")
    if errors:
        for e in errors[:50]:
            print(f"check-dist: {e}", file=sys.stderr)
        print(f"check-dist: {len(errors)} problem(s)", file=sys.stderr)
        return 1
    print(f"check-dist: OK ({len(pages)} pages, {checked} root-absolute URLs under {base})")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)
    p = sub.add_parser("landing")
    p.add_argument("--manifest", required=True, type=Path)
    p.add_argument("--generated", required=True, type=Path)
    p.add_argument("--navigation", required=True, type=Path)
    p.add_argument("--base", required=True)
    p = sub.add_parser("check-dist")
    p.add_argument("--dist", required=True, type=Path)
    p.add_argument("--base", required=True)
    p.add_argument("--site-url", required=True)
    args = parser.parse_args()
    if args.command == "landing":
        return landing(args.manifest, args.generated, args.navigation, args.base)
    if not URL_RE.fullmatch(args.site_url):
        return die(f"invalid site URL {args.site_url!r}")
    return check_dist(args.dist, args.base, args.site_url)


if __name__ == "__main__":
    sys.exit(main())
