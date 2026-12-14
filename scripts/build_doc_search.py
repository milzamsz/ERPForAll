#!/usr/bin/env python3
"""
Two-tier MiniSearch documentation indexer (ADR 0043 §4, §5).

Extracts and partitions documentation into:
1. Primary tier (primary.json): titles, section heading anchors, descriptions,
   and technical identifiers (models, rpc, spec_ids) across the entire version/locale.
   Uncompressed budget: ~1.0-1.5 MiB for 2,000 pages, <=3 MiB for 4,000 pages.
2. Secondary body shards (shards/<shard_id>.json): prose body text partitioned
   into module groups sized <=8 MiB uncompressed (<=2 MiB wire transfer) per shard.
   N = ceil(body corpus size / 8 MiB).
3. Shards manifest (shards_manifest.json): directory of shards and module mappings.

Licence: MIT OR Apache-2.0
"""

from __future__ import annotations

import argparse
import html
import json
import math
import os
import re
import sys
import unicodedata
from collections import defaultdict
from pathlib import Path
from typing import Any, Dict, List, Optional, Set, Tuple

# ADR 0043 §4 normative limits
MAX_QUERY_CHARS = 256
MAX_QUERY_TOKENS = 16
MAX_RESULTS = 50
MAX_SHARD_BYTES = 8 * 1024 * 1024  # 8 MiB uncompressed
MAX_PRIMARY_TIER_2K_BYTES = int(1.5 * 1024 * 1024)  # 1.5 MiB
MAX_PRIMARY_TIER_4K_BYTES = 3 * 1024 * 1024  # 3 MiB
MAX_RESIDENT_MEMORY_2K_BYTES = 20 * 1024 * 1024  # 20 MiB
MAX_RESIDENT_MEMORY_4K_BYTES = 25 * 1024 * 1024  # 25 MiB
MEMORY_CEILING_BYTES = 64 * 1024 * 1024  # 64 MiB strict ceiling

# Elevated scoring weights (ADR 0043 §4)
WEIGHT_IDENTIFIER = 5.0
WEIGHT_TITLE_HEADING = 3.0
WEIGHT_DESCRIPTION = 2.0
WEIGHT_BODY = 1.0

# Regex helpers
RE_FRONTMATTER = re.compile(r"^---\r?\n(.*?)\r?\n---\r?\n", re.DOTALL)
RE_HEADING_WITH_ANCHOR = re.compile(
    r'<a\s+id=["\']([a-z0-9][a-z0-9-]*)["\']>(?:\s*</a>)?\s*\r?\n(#{2,3})\s+(.+?)(?:\r?\n|$)',
    re.IGNORECASE,
)
RE_RAW_HEADING = re.compile(r"^(#{1,6})\s+(.+?)$", re.MULTILINE)
RE_CODE_BLOCK = re.compile(r"```.*?```", re.DOTALL)
RE_INLINE_CODE = re.compile(r"`([^`]+)`")
RE_TOKEN = re.compile(r"[\w.-]+", re.UNICODE)


def escape_snippet(text: str) -> str:
    """Escape text for snippet rendering, strictly preventing HTML injection."""
    return html.escape(text, quote=True)


def normalize_text(text: str) -> str:
    """Unicode NFC normalisation, as the JS engine's normalizeText (composed and decomposed forms compare equal)."""
    return unicodedata.normalize("NFC", text)


def word_tokens(text: str, lower: bool = True) -> List[str]:
    """NFC-normalised (and by default lowercased) word tokens, the same split as the JS tokenizeText."""
    if not text:
        return []
    text = normalize_text(text)
    if lower:
        text = text.lower()
    return RE_TOKEN.findall(text)


def tokenize(text: str, lower: bool = True) -> List[str]:
    """Tokenize text into lowercase alphanumeric and identifier tokens."""
    tokens = word_tokens(text, lower)
    # Also split on dots/hyphens/underscores for identifier search
    sub_tokens = []
    for t in tokens:
        sub_tokens.append(t)
        parts = re.split(r"[._-]+", t)
        if len(parts) > 1:
            for p in parts:
                if p and p != t:
                    sub_tokens.append(p)
    return sub_tokens


def damerau_levenshtein(s1: str, s2: str) -> int:
    """Compute Damerau-Levenshtein distance with insertions, deletions, substitutions, and transpositions."""
    len1, len2 = len(s1), len(s2)
    if abs(len1 - len2) > 1 and max(len1, len2) > 4:
        # Fast exit for distance > 1 if length difference exceeds 1
        return abs(len1 - len2)

    H = {}
    for i in range(-1, len1 + 1):
        H[(i, -1)] = i + 1
    for j in range(-1, len2 + 1):
        H[(-1, j)] = j + 1

    for i in range(len1):
        for j in range(len2):
            cost = 0 if s1[i] == s2[j] else 1
            H[(i, j)] = min(
                H[(i - 1, j)] + 1,      # deletion
                H[(i, j - 1)] + 1,      # insertion
                H[(i - 1, j - 1)] + cost,  # substitution
            )
            if i > 0 and j > 0 and s1[i] == s2[j - 1] and s1[i - 1] == s2[j]:
                H[(i, j)] = min(H[(i, j)], H[(i - 2, j - 2)] + 1)  # transposition

    return H[(len1 - 1, len2 - 1)]


def extract_frontmatter_and_body(content: str, filepath: str = "") -> Tuple[Dict[str, Any], str]:
    """Parse YAML frontmatter and separate Markdown body."""
    match = RE_FRONTMATTER.match(content)
    if not match:
        raise ValueError(f"ERR_MISSING_FRONTMATTER: {filepath or 'content'} missing YAML frontmatter enclosed in --- delimiters")
    fm_raw = match.group(1)
    body = content[match.end():]

    script_path = Path(__file__).resolve().parent / "check-doc-site.py"
    if script_path.exists():
        import importlib.util
        spec = importlib.util.spec_from_file_location("check_doc_site", script_path)
        if spec and spec.loader:
            mod = importlib.util.module_from_spec(spec)
            sys.modules["check_doc_site"] = mod
            spec.loader.exec_module(mod)
            if hasattr(mod, "StrictYamlParser"):
                parser = mod.StrictYamlParser(fm_raw, filepath or "doc.md")
                fm, errors = parser.parse()
                if errors:
                    raise ValueError(f"ERR_FRONTMATTER_SYNTAX: {filepath}: {errors[0].message}")
                return fm, body

    # Fallback strict parser when check-doc-site.py is not present
    fm: Dict[str, Any] = {}
    current_key: Optional[str] = None
    list_items: List[Any] = []

    for line_idx, line in enumerate(fm_raw.splitlines(), start=1):
        line = line.rstrip()
        if not line or line.startswith("#"):
            continue
        if line.startswith("  - ") or line.startswith("- "):
            val = line.lstrip(" -").strip()
            if not current_key:
                raise ValueError(f"ERR_FRONTMATTER_SYNTAX: {filepath}:{line_idx}: list item without preceding key")
            if current_key == "rpc" and ":" in val:
                k, v = val.split(":", 1)
                list_items.append({k.strip(): v.strip()})
            else:
                list_items.append(val.strip('"\''))
            continue

        if ":" not in line:
            raise ValueError(f"ERR_FRONTMATTER_SYNTAX: {filepath}:{line_idx}: invalid key-value line: '{line}'")

        if current_key and list_items:
            fm[current_key] = list_items
            list_items = []
        k, v = line.split(":", 1)
        k = k.strip()
        v = v.strip()
        current_key = k
        if not v:
            list_items = []
        else:
            if v.startswith("[") and v.endswith("]"):
                try:
                    fm[k] = json.loads(v)
                except json.JSONDecodeError as err:
                    raise ValueError(f"ERR_FRONTMATTER_SYNTAX: {filepath}:{line_idx}: invalid JSON array for '{k}': {err}")
                current_key = None
            elif v.isdigit():
                fm[k] = int(v)
                current_key = None
            elif v in ("true", "false"):
                fm[k] = (v == "true")
                current_key = None
            else:
                fm[k] = v.strip('"\'')
                current_key = None

    if current_key and list_items:
        fm[current_key] = list_items

    return fm, body


class DocSearchIndexer:
    """Indexes documentation into two-tier MiniSearch shards."""

    def __init__(self) -> None:
        self.documents: List[Dict[str, Any]] = []

    def add_document(self, page_id: str, content: str, filepath: str = "") -> None:
        """Parse and add a documentation page."""
        fm, body = extract_frontmatter_and_body(content, filepath=filepath)

        page_id = fm.get("id", page_id)
        if not page_id:
            raise ValueError(f"ERR_MISSING_FIELD: {filepath or 'content'} missing required 'id' in front matter")
        title = fm.get("title", "")
        if not title:
            raise ValueError(f"ERR_MISSING_FIELD: {filepath or 'content'} missing required 'title' in front matter")
        description = fm.get("description", "")
        if not description:
            raise ValueError(f"ERR_MISSING_FIELD: {filepath or 'content'} missing required 'description' in front matter")

        # The strict front-matter parser returns int/float/bool/None/list/dict for unquoted scalars and
        # flow syntax (check-doc-site.py StrictYamlParser._parse_scalar_or_flow); indexed text must be a string.
        for field, value in (("title", title), ("description", description)):
            if not isinstance(value, str):
                raise ValueError(
                    f"ERR_FRONTMATTER_TYPE: {filepath or page_id}: front-matter field {field!r} must be a string, "
                    f"got {type(value).__name__} {value!r}"
                )

        lang = fm.get("lang", "en")
        version = fm.get("version", "next")
        audience = fm.get("audience", "developer")
        module = fm.get("module", "core")

        models = fm.get("models", [])
        if isinstance(models, str):
            models = [models]

        rpc_list = fm.get("rpc", [])
        rpc_methods: List[str] = []
        if isinstance(rpc_list, list):
            for r in rpc_list:
                if isinstance(r, dict):
                    m = r.get("model", "")
                    meth = r.get("method", "")
                    if m and meth:
                        rpc_methods.append(f"{m}.{meth}")
                elif isinstance(r, str):
                    rpc_methods.append(r)

        spec_ids = fm.get("spec_ids", [])
        if isinstance(spec_ids, str):
            spec_ids = [spec_ids]

        # Extract explicit heading anchors
        headings: List[Dict[str, str]] = []
        clean_body = RE_CODE_BLOCK.sub(" ", body)
        for anchor_id, hashes, heading_text in RE_HEADING_WITH_ANCHOR.findall(clean_body):
            headings.append({
                "id": anchor_id.strip(),
                "depth": len(hashes),
                "text": heading_text.strip(),
            })

        # Parse sections for body search
        sections: List[Dict[str, str]] = []
        current_anchor = "top"
        current_text: List[str] = []

        lines = body.splitlines()
        i = 0
        while i < len(lines):
            line = lines[i]
            anchor_match = re.match(r'<a\s+id=["\']([a-z0-9][a-z0-9-]*)["\']>(?:\s*</a>)?', line.strip(), re.IGNORECASE)
            if anchor_match and i + 1 < len(lines) and lines[i + 1].startswith("#"):
                # Save previous section
                if current_text:
                    sections.append({
                        "anchor": current_anchor,
                        "text": " ".join(current_text).strip(),
                    })
                    current_text = []
                current_anchor = anchor_match.group(1)
                i += 2  # skip anchor and heading line
                continue
            elif line.startswith("#"):
                if current_text:
                    sections.append({
                        "anchor": current_anchor,
                        "text": " ".join(current_text).strip(),
                    })
                    current_text = []
                current_anchor = "top"
                i += 1
                continue

            # Strip code formatting for body prose indexing
            stripped = RE_INLINE_CODE.sub(r"\1", line).strip()
            if stripped and not stripped.startswith("```"):
                current_text.append(stripped)
            i += 1

        if current_text:
            sections.append({
                "anchor": current_anchor,
                "text": " ".join(current_text).strip(),
            })

        self.documents.append({
            "id": page_id,
            "lang": lang,
            "version": version,
            "audience": audience,
            "module": module,
            # Indexed text is NFC so the engines (which normalise queries the same way) match it;
            # ids, anchors, models and paths are kept exactly as written.
            "title": normalize_text(title),
            "description": normalize_text(description),
            "models": models,
            "rpc": rpc_methods,
            "spec_ids": spec_ids,
            "headings": [{**h, "text": normalize_text(h["text"])} for h in headings],
            "sections": [{**sec, "text": normalize_text(sec["text"])} for sec in sections],
            "filepath": filepath,
        })

    def build_indexes(
        self,
        target_lang: str,
        target_version: str,
    ) -> Tuple[Dict[str, Any], List[Dict[str, Any]], Dict[str, Any]]:
        """
        Build primary tier index, secondary body shards, and shards manifest for (lang, version).
        Enforces ADR 0043 §4 shard size limit (<=8 MiB per shard).
        """
        docs = [
            d for d in self.documents
            if d["lang"] == target_lang and d["version"] == target_version
        ]

        # Group docs into module groups for body shards
        # e.g., (audience, module)
        groups: Dict[str, List[Dict[str, Any]]] = defaultdict(list)
        for doc in docs:
            group_key = f"{doc['audience']}_{doc['module']}"
            groups[group_key].append(doc)

        body_shards: List[Dict[str, Any]] = []
        page_to_shard: Dict[str, str] = {}

        for group_key, group_docs in sorted(groups.items()):
            current_shard_docs: List[Dict[str, Any]] = []
            current_shard_bytes = 0
            sub_shard_idx = 1

            for doc in group_docs:
                doc_repr = {
                    "page_id": doc["id"],
                    "title": doc["title"],
                    "module": doc["module"],
                    "sections": doc["sections"],
                }
                doc_bytes = len(json.dumps(doc_repr, ensure_ascii=False).encode("utf-8"))

                if current_shard_bytes + doc_bytes > MAX_SHARD_BYTES and current_shard_docs:
                    # Flush current shard
                    shard_id = f"shard_{group_key}_{sub_shard_idx}"
                    shard_data = {
                        "shard_id": shard_id,
                        "lang": target_lang,
                        "version": target_version,
                        "audience": group_docs[0]["audience"],
                        "modules": [doc["module"] for doc in current_shard_docs],
                        "docs": current_shard_docs,
                    }
                    body_shards.append(shard_data)
                    for d in current_shard_docs:
                        page_to_shard[d["page_id"]] = shard_id
                    sub_shard_idx += 1
                    current_shard_docs = []
                    current_shard_bytes = 0

                current_shard_docs.append(doc_repr)
                current_shard_bytes += doc_bytes

            if current_shard_docs:
                shard_id = f"shard_{group_key}_{sub_shard_idx}"
                shard_data = {
                    "shard_id": shard_id,
                    "lang": target_lang,
                    "version": target_version,
                    "audience": group_docs[0]["audience"],
                    "modules": [doc["module"] for doc in current_shard_docs],
                    "docs": current_shard_docs,
                }
                body_shards.append(shard_data)
                for d in current_shard_docs:
                    page_to_shard[d["page_id"]] = shard_id

        # If no body shards were created (e.g. empty docs), create empty default
        if not body_shards and docs:
            shard_id = f"shard_{target_lang}_{target_version}_1"
            body_shards.append({
                "shard_id": shard_id,
                "lang": target_lang,
                "version": target_version,
                "audience": "developer",
                "modules": ["core"],
                "docs": [],
            })

        # Primary tier (always resident on search intent)
        primary_docs: List[Dict[str, Any]] = []
        for doc in docs:
            primary_docs.append({
                "id": doc["id"],
                "title": doc["title"],
                "description": doc["description"],
                "audience": doc["audience"],
                "module": doc["module"],
                "models": doc["models"],
                "rpc": doc["rpc"],
                "spec_ids": doc["spec_ids"],
                "headings": doc["headings"],
                "shard_id": page_to_shard.get(doc["id"], ""),
            })

        primary_tier = {
            "lang": target_lang,
            "version": target_version,
            "doc_count": len(primary_docs),
            "docs": primary_docs,
        }

        # Shards manifest
        shards_manifest = {
            "lang": target_lang,
            "version": target_version,
            "total_shards": len(body_shards),
            "shards": [
                {
                    "shard_id": s["shard_id"],
                    "audience": s["audience"],
                    "modules": sorted(list(set(s["modules"]))),
                    "doc_count": len(s["docs"]),
                    "byte_size": len(json.dumps(s, ensure_ascii=False).encode("utf-8")),
                }
                for s in body_shards
            ],
            "page_to_shard": page_to_shard,
        }

        return primary_tier, body_shards, shards_manifest

    def save_indexes(
        self,
        output_dir: Path,
        target_lang: str,
        target_version: str,
    ) -> Tuple[Path, List[Path], Path]:
        """Build and serialize search indexes to disk."""
        primary_tier, body_shards, shards_manifest = self.build_indexes(target_lang, target_version)

        target_dir = output_dir / target_lang / target_version
        shards_dir = target_dir / "shards"
        shards_dir.mkdir(parents=True, exist_ok=True)

        primary_path = target_dir / "primary.json"
        with open(primary_path, "w", encoding="utf-8") as f:
            json.dump(primary_tier, f, ensure_ascii=False, indent=2)

        shard_paths: List[Path] = []
        for shard in body_shards:
            shard_path = shards_dir / f"{shard['shard_id']}.json"
            with open(shard_path, "w", encoding="utf-8") as f:
                json.dump(shard, f, ensure_ascii=False, indent=2)
            shard_paths.append(shard_path)

        manifest_path = target_dir / "shards_manifest.json"
        with open(manifest_path, "w", encoding="utf-8") as f:
            json.dump(shards_manifest, f, ensure_ascii=False, indent=2)

        return primary_path, shard_paths, manifest_path


def main() -> None:
    parser = argparse.ArgumentParser(description="Build two-tier documentation search index (ADR 0043)")
    parser.add_argument("--docs-dir", required=True, type=Path, help="Root directory containing Markdown pages")
    parser.add_argument("--out-dir", required=True, type=Path, help="Output directory for generated indexes")
    parser.add_argument("--version", default="next", help="Target documentation release version")
    supported_locales = ("en", "id")
    parser.add_argument("--lang", choices=[*supported_locales, "both", "published"], default="both",
                        help="Target locale, or all locales authored for the version (published)")
    args = parser.parse_args()

    indexer = DocSearchIndexer()
    for root, dirs, files in os.walk(args.docs_dir):
        dirs.sort()
        for f in sorted(files):
            if f.endswith(".md"):
                p = Path(root) / f
                content = p.read_text(encoding="utf-8")
                indexer.add_document(p.stem, content, filepath=p.relative_to(args.docs_dir).as_posix())

    if args.lang == "published":
        locales = set()
        for doc in indexer.documents:
            if doc["version"] != args.version:
                continue
            locale = doc["lang"]
            if locale not in supported_locales:
                parser.error(f"unsupported documentation locale {locale!r} for {doc['id']!r}")
            locales.add(locale)
        if not locales:
            parser.error(f"no published documentation for version {args.version!r}")
    else:
        locales = supported_locales if args.lang == "both" else [args.lang]
    for loc in sorted(locales):
        p_path, s_paths, m_path = indexer.save_indexes(args.out_dir, loc, args.version)
        print(f"Built search indexes for ({loc}, {args.version}):")
        print(f"  Primary tier: {p_path} ({p_path.stat().st_size} bytes)")
        print(f"  Body shards:  {len(s_paths)} shards")
        print(f"  Manifest:     {m_path}")


if __name__ == "__main__":
    main()
