#!/usr/bin/env python3
"""ERPForAll documentation site schema, manifest, anchor, and translation checker.

Implements ADR 0043 §2, §3, §6:
  - YAML front-matter JSON Schema v1 parser and validator
  - Publication manifest validator and publication boundary enforcement
  - Explicit heading ASCII anchor linter
  - Translation source hash and explicit anchor parity checker

Usage:
  scripts/check-doc-site.py --manifest <path/to/manifest.json> [--json]
  scripts/check-doc-site.py <path/to/doc.md> ... [--json]
  scripts/check-doc-site.py --hash <path/to/en_doc.md>
  scripts/check-doc-site.py --test-fixtures

Exit status: 0 if valid, 1 if any validation error is found, 2 if a docs/schema/*.json file cannot be loaded.
"""

from __future__ import annotations

import argparse
from bisect import bisect_right
from dataclasses import dataclass
import hashlib
import html
from html.parser import HTMLParser
from urllib.parse import urlsplit, unquote, quote
import json
import os
from pathlib import Path
import re
import sys
from typing import Any

# Limits per ADR 0043 §3 that a JSON Schema cannot express (file and front-matter byte sizes, YAML nesting).
# Every other rule (required/allowed keys, enums, patterns, lengths, item limits) comes from docs/schema/*.json.
MAX_FRONTMATTER_BYTES = 32 * 1024  # 32 KiB
MAX_FILE_BYTES = 1024 * 1024       # 1 MiB
MAX_YAML_DEPTH = 8

DEFAULT_SCHEMA_DIR = Path(__file__).resolve().parent.parent / "docs" / "schema"
SCHEMA_FILES = {
    "frontmatter": "frontmatter.v1.schema.json",
    "manifest": "manifest.v1.schema.json",
    "releases": "releases.v1.schema.json",
}

FLOW_STRICT_JSON_HINT = (
    'flow lists and mappings must be strict JSON (double-quoted strings, no bare words), '
    'e.g. models: ["res.partner", "sale.order"]; or use a block list'
)

ANCHOR_ID_RE = re.compile(r"^[a-z0-9][a-z0-9-]*$")
ANCHOR_TAG_RE = re.compile(r'^\s*<a\s+id="([^"]+)">\s*</a>\s*$')
HTML_TAG_RE = re.compile(r'<([a-zA-Z/][^>]*)>')

EXCLUDED_BOUNDARY_PATTERNS = [
    "docs/plans/",
    "docs/design/",
    "docs/reviews/",
    "docs/compare/",
    "docs/status.md",
    "docs/deploy/",
    "docs/dev-setup.md",
    "docs/schema/",
    ".crew/",
    "odoo/",
    "odoo-enterprise/",
    ".git/",
]

# Words that must not appear anywhere in a published source, code blocks included: the upstream Enterprise tree
# and the team's internal hosts and tooling. A page naming them is excluded from the manifest, not edited around.
FORBIDDEN_CONTENT_RE = re.compile(
    r"odoo-enterprise|://[a-z0-9.-]+\.(?:internal|localnet)\b|192\.168\.|crewbus", re.IGNORECASE)


def prose_lines(text: str):
    """Yield non-code lines with original positions; fences close only with their marker/length."""
    fence = None
    for number, line in enumerate(text.splitlines(keepends=True), 1):
        marker = re.match(r'^ {0,3}(`{3,}|~{3,})(.*?)(?:\r?\n)?$', line)
        if fence:
            if re.fullmatch(r' {0,3}' + re.escape(fence[0]) + '{' + str(fence[1]) + r',}[ \t]*(?:\r?\n)?', line):
                fence = None
            continue
        if marker and not (marker[1][0] == '`' and '`' in marker[2]):
            fence = (marker[1][0], len(marker[1]))
            continue
        if line.startswith(('    ', '\t')):
            continue
        yield number, line


@dataclass(frozen=True)
class MarkdownLink:
    target: str
    line: int
    image: bool
    start: int
    end: int


def markdown_prose(text: str) -> str:
    """Mask code blocks and spans while preserving character offsets."""
    if len(text.encode('utf-8')) > MAX_FILE_BYTES:
        raise ValueError('Markdown input exceeds 1 MiB')
    active = {number for number, _ in prose_lines(text)}
    mask = list(text)
    offset = 0
    for number, line in enumerate(text.splitlines(keepends=True), 1):
        if number not in active:
            mask[offset:offset + len(line)] = ['\n' if c == '\n' else ' ' for c in line]
        offset += len(line)
    visible = ''.join(mask)
    # Index backtick runs once; lookup of a matching delimiter is constant time.
    runs = list(re.finditer(r'`+', visible))
    next_run, pairs = {}, {}
    for run in reversed(runs):
        length = run.end() - run.start()
        if length in next_run:
            pairs[run.start()] = next_run[length]
        next_run[length] = run
    consumed_until = 0
    for run in runs:
        if run.start() < consumed_until:
            continue
        close = pairs.get(run.start())
        if close is not None:
            mask[run.start():close.end()] = [' '] * (close.end() - run.start())
            consumed_until = close.end()
    return ''.join(mask)


def strip_html_comments(text: str) -> tuple[str, int | None]:
    """Keep source line numbers and report the opening line of any unfinished comment."""
    if '<!--' not in text:
        return text, None
    prose = markdown_prose(text)
    parts = []
    offset = 0
    while (start := prose.find('<!--', offset)) != -1:
        # A closing delimiter inside a comment is literal, even on an indented line.
        end = text.find('-->', start + 4)
        if end == -1:
            return ''.join(parts) + text[offset:], text.count('\n', 0, start) + 1
        parts.append(text[offset:start])
        parts.append('\n' * text.count('\n', start, end))
        offset = end + 3
    return ''.join(parts) + text[offset:], None


def extract_markdown_links(text: str) -> list[MarkdownLink]:
    """Scan inline CommonMark destinations, preserving byte-independent string replacement spans.

    Fenced/indented code and matching code spans are ignored. Destinations support
    escaped punctuation, angle delimiters, balanced parentheses and optional titles.
    Input is bounded by the same 1 MiB page limit as the document validator.
    """
    visible = markdown_prose(text)
    mask = list(visible)
    newlines = [index for index, character in enumerate(text) if character == '\n']
    definitions = {}
    definition_pattern = re.compile(r'^ {0,3}\[([^\]\n]+)\]:[ \t]*(?:<([^>\n]*)>|([^\s]+))', re.MULTILINE)
    normalize = lambda label: ' '.join(label.split()).casefold()
    for match in definition_pattern.finditer(visible):
        group = 2 if match[2] is not None else 3
        key = normalize(match[1])
        if key not in definitions:
            definitions[key] = (match.start(group), match.end(group))
        mask[match.start():match.end()] = [' '] * (match.end() - match.start())
    visible = ''.join(mask)
    # Pair brackets once, so unmatched/nested labels cannot trigger quadratic scans.
    bracket_stack, bracket_pairs = [], {}
    cursor = 0
    while cursor < len(visible):
        if visible[cursor] == '\\':
            cursor += 2
            continue
        if visible[cursor] == '[':
            bracket_stack.append(cursor)
        elif visible[cursor] == ']' and bracket_stack:
            bracket_pairs[bracket_stack.pop()] = cursor
        cursor += 1
    links, references = [], set()
    i = 0
    while i < len(visible):
        if visible[i] == '\\':
            i += 2
            continue
        image = visible.startswith('![', i)
        bracket = i + 1 if image else i
        if visible[bracket:bracket + 1] != '[':
            i += 1
            continue
        close = bracket_pairs.get(bracket)
        if close is None:
            i += 1
            continue
        j = close + 1
        if visible[j:j + 1] != '(':
            label = visible[bracket + 1:close]
            if visible[j:j + 1] == '[' and j in bracket_pairs:
                reference_end = bracket_pairs[j]
                label = visible[j + 1:reference_end] or label
                j = reference_end + 1
            key = normalize(label)
            if key in definitions:
                references.add(key)
                i = j
            else:
                i += 1
            continue
        j += 1
        while j < len(visible) and visible[j].isspace():
            j += 1
        angled = visible[j:j + 1] == '<'
        start = j + 1 if angled else j
        j = start
        parens = 0
        while j < len(visible):
            c = visible[j]
            if c == '\\':
                j += 2
                continue
            if angled:
                if c == '>':
                    break
                if c == '\n':
                    break
            else:
                if c == '(':
                    parens += 1
                elif c == ')':
                    if parens == 0:
                        break
                    parens -= 1
                elif c.isspace() and parens == 0:
                    break
            j += 1
        end = j
        if angled:
            if visible[j:j + 1] != '>':
                i += 1
                continue
            j += 1
        while j < len(visible) and visible[j].isspace():
            j += 1
        if visible[j:j + 1] in ('"', "'", '('):
            quote = ')' if visible[j] == '(' else visible[j]
            j += 1
            while j < len(visible) and visible[j] != quote:
                j += 2 if visible[j] == '\\' else 1
            j += 1
            while j < len(visible) and visible[j].isspace():
                j += 1
        if visible[j:j + 1] != ')':
            i += 1
            continue
        target = re.sub(r'\\([!"#$%&\'()*+,\-./:;<=>?@\[\\\]^_`{|}~])', r'\1', text[start:end])
        links.append(MarkdownLink(html.unescape(target), bisect_right(newlines, i) + 1, image, start, end))
        # A linked screenshot has both an image source and an outer destination.
        i = bracket + 1 if visible.startswith('![', bracket + 1) else j + 1
    for key in references:
        start, end = definitions[key]
        target = html.unescape(re.sub(r'\\([!"#$%&\'()*+,\-./:;<=>?@\[\\\]^_`{|}~])', r'\1', text[start:end]))
        links.append(MarkdownLink(target, bisect_right(newlines, start) + 1, False, start, end))
    return sorted(links, key=lambda link: link.start)

def resolve_internal_link(root, source_file, link_target, inventory, lang='en', version='next'):
    parsed = urlsplit(link_target)
    if parsed.scheme or parsed.netloc:
        if parsed.scheme.lower() in ('http', 'https', 'mailto', 'tel') or (not parsed.scheme and parsed.netloc):
            return link_target, link_target, []
        return None, None, [ValidationError('ERR_UNSAFE_LINK_SCHEME', source_file,
            f"Unsupported link scheme '{parsed.scheme}'")]

    anchor = unquote(parsed.fragment) or None
    path = unquote(parsed.path)
    source = (root / source_file).resolve()
    target = (root / path.lstrip('/')).resolve() if path.startswith('/') else ((source.parent / path).resolve() if path else source)
    if not target.is_relative_to(root):
        return None, None, [ValidationError('ERR_PUBLICATION_BOUNDARY', source_file,
            f"Link target '{link_target}' resolves outside repository root: {target}")]
    rel = target.relative_to(root).as_posix()
    for forbidden in EXCLUDED_BOUNDARY_PATTERNS:
        if rel == forbidden.rstrip('/') or rel.startswith(forbidden):
            return None, None, [ValidationError('ERR_PUBLICATION_BOUNDARY', source_file,
                f"Link target '{link_target}' is inside forbidden internal boundary ('{forbidden}')")]
    target_info = inventory['file_to_page'].get(rel)
    if target_info is None and path.startswith('/'):
        route = path.strip('/')
        if route.endswith('.md'):
            route = route[:-3]
        pieces = route.split('/')
        if len(pieces) > 2 and pieces[0] in ('en', 'id'):
            # Source URLs belong to the authored inventory, even when export binds
            # that inventory to a different release in the emitted URLs.
            source_version = inventory.get('version', version)
            if pieces[1] != source_version:
                return None, None, [ValidationError('ERR_LINK_VERSION_MISMATCH', source_file,
                    f"Link version '{pieces[1]}' differs from inventory version '{source_version}'")]
            route = '/'.join(pieces[2:])
            lang = pieces[0]
        aliases = inventory.get('aliases', {})
        seen = set()
        while route in aliases and route not in seen:
            seen.add(route)
            route = aliases[route]
        if route in inventory['pages'] and lang in inventory['pages'][route]:
            target_info = (route, lang)
    if target_info is None:
        # Assets retain their repository-relative identity in the exported version.
        if target.suffix.lower() in ('.png', '.jpg', '.jpeg', '.gif', '.webp', '.svg', '.avif', '.pdf') and target.is_file():
            if target.stat().st_size > MAX_FILE_BYTES:
                return None, None, [ValidationError('ERR_ASSET_TOO_LARGE', source_file, f'Asset exceeds 1 MiB: {rel}')]
            asset_url = f'/{lang}/{version}/assets/{quote(rel, safe="/")}'
            if parsed.query:
                asset_url += '?' + parsed.query
            if parsed.fragment:
                asset_url += '#' + parsed.fragment
            return asset_url, asset_url, []
        return None, None, [ValidationError('ERR_BROKEN_LINK', source_file,
            f"Link target '{link_target}' (resolved to '{rel}') is not in published manifest inventory")]
    page_id, target_lang = target_info
    entry = inventory['pages'][page_id][target_lang]
    aliases = entry.get('anchor_aliases', {})
    visited = set()
    while anchor in aliases and anchor not in visited:
        visited.add(anchor)
        target_anchor = aliases[anchor]
        if not isinstance(target_anchor, str):
            return None, None, [ValidationError('ERR_INVALID_ANCHOR_ALIAS', source_file,
                f"Anchor alias '{anchor}' on page '{page_id}' must target a string")]
        anchor = target_anchor
    if anchor and anchor not in entry['anchors']:
        return None, None, [ValidationError('ERR_BROKEN_ANCHOR', source_file,
            f"Anchor '#{anchor}' not found in target page '{page_id}' ({rel})")]
    query = '?' + parsed.query if parsed.query else ''
    fragment = '#' + anchor if anchor else ''
    if not path:
        return query + fragment, query + fragment, []
    return (f'/{target_lang}/{version}/{page_id}/' + query + fragment,
            f'/{target_lang}/{version}/{page_id}.md' + query + fragment, [])


class RenderedHeadingParser(HTMLParser):
    """Parse actual HTML attributes; restrict built Starlight pages to authored content."""
    VOID_TAGS = {'area', 'base', 'br', 'col', 'embed', 'hr', 'img', 'input', 'link', 'meta', 'param', 'source', 'track', 'wbr'}

    def __init__(self):
        super().__init__(convert_charrefs=True)
        self.headings = []
        self.current = None
        self.unconsumed = []
        self.scoped_headings = []
        self.scoped_unconsumed = []
        self.stack = []
        self.content_depth = None
        self.found_content = False

    def handle_starttag(self, tag, attrs):
        if tag not in self.VOID_TAGS:
            self.stack.append(tag)
        classes = next((value for key, value in attrs if key == 'class'), '') or ''
        if 'sl-markdown-content' in classes.split():
            self.content_depth = len(self.stack)
            self.found_content = True
        if tag == 'a' and any(key == 'id' for key, _ in attrs):
            raw = self.get_starttag_text()
            self.unconsumed.append(raw)
            if self.content_depth is not None:
                self.scoped_unconsumed.append(raw)
        if tag in ('h2', 'h3'):
            self.current = [tag, attrs, '']
            self.headings.append(self.current)
            if self.content_depth is not None:
                self.scoped_headings.append(self.current)

    def handle_startendtag(self, tag, attrs):
        self.handle_starttag(tag, attrs)
        if tag not in self.VOID_TAGS:
            self.handle_endtag(tag)

    def handle_data(self, data):
        if self.current is not None:
            self.current[2] += data

    def handle_endtag(self, tag):
        if self.current is not None and tag == self.current[0]:
            self.current = None
        if tag in self.stack:
            index = len(self.stack) - 1 - self.stack[::-1].index(tag)
            del self.stack[index:]
        if self.content_depth is not None and len(self.stack) < self.content_depth:
            self.content_depth = None

@dataclass
class ValidationError:
    code: str
    file: str
    message: str
    line: int | None = None
    field: str | None = None

    def to_dict(self) -> dict[str, Any]:
        d: dict[str, Any] = {
            "code": self.code,
            "file": self.file,
            "message": self.message,
        }
        if self.line is not None:
            d["line"] = self.line
        if self.field is not None:
            d["field"] = self.field
        return d

    def __str__(self) -> str:
        loc = self.file
        if self.line is not None:
            loc += f":{self.line}"
        if self.field:
            loc += f" ({self.field})"
        return f"{loc}: [{self.code}] {self.message}"


class SchemaLoadError(Exception):
    """A schema file under docs/schema/ is missing, unreadable or unusable. Never recovered from."""


# JSON Schema keywords the checker enforces. A schema using any other validating keyword is refused at load,
# so a constraint added to a schema file can never be silently ignored.
_ENFORCED_KEYWORDS = {
    "type", "const", "enum", "pattern", "minLength", "maxLength", "minItems", "maxItems", "uniqueItems",
    "items", "required", "properties", "additionalProperties", "if", "then", "else", "not",
}
_ANNOTATION_KEYWORDS = {"$schema", "$id", "title", "description"}
_JSON_TYPES = {
    "string": lambda v: isinstance(v, str),
    "integer": lambda v: isinstance(v, int) and not isinstance(v, bool),
    "boolean": lambda v: isinstance(v, bool),
    "array": lambda v: isinstance(v, list),
    "object": lambda v: isinstance(v, dict),
    "null": lambda v: v is None,
}
# Error-code mapping for schema constraints the site tooling reports under dedicated codes.
_ID_FIELDS = {"id", "aliases", "translation_exemptions", "page_aliases"}
_REQUIRED_CODES = {"source_hash": "ERR_SOURCE_HASH_REQUIRED"}
_FORBIDDEN_CODES = {"source_hash": "ERR_SOURCE_HASH_FORBIDDEN"}


def _check_schema_node(node: Any, where: str, file_name: str) -> None:
    if not isinstance(node, dict):
        raise SchemaLoadError(f"{file_name}: {where} must be a JSON object")
    for key in node:
        if key not in _ENFORCED_KEYWORDS and key not in _ANNOTATION_KEYWORDS:
            raise SchemaLoadError(f"{file_name}: {where} uses keyword '{key}' which the checker does not enforce")
    if "type" in node:
        types = node["type"] if isinstance(node["type"], list) else [node["type"]]
        for t in types:
            if t not in _JSON_TYPES:
                raise SchemaLoadError(f"{file_name}: {where} has unsupported type '{t}'")
    if "pattern" in node:
        try:
            re.compile(node["pattern"])
        except (re.error, TypeError) as e:
            raise SchemaLoadError(f"{file_name}: {where} has an invalid pattern: {e}") from e
    if "required" in node and not (isinstance(node["required"], list) and all(isinstance(k, str) for k in node["required"])):
        raise SchemaLoadError(f"{file_name}: {where}.required must be a list of strings")
    if "enum" in node and not isinstance(node["enum"], list):
        raise SchemaLoadError(f"{file_name}: {where}.enum must be a list")
    for lim in ("minLength", "maxLength", "minItems", "maxItems"):
        if lim in node and (not isinstance(node[lim], int) or isinstance(node[lim], bool) or node[lim] < 0):
            raise SchemaLoadError(f"{file_name}: {where}.{lim} must be a non-negative integer")
    if "properties" in node:
        if not isinstance(node["properties"], dict):
            raise SchemaLoadError(f"{file_name}: {where}.properties must be an object")
        for name, sub in node["properties"].items():
            _check_schema_node(sub, f"{where}.properties.{name}", file_name)
    if "items" in node:
        _check_schema_node(node["items"], f"{where}.items", file_name)
    ap = node.get("additionalProperties")
    if isinstance(ap, dict):
        _check_schema_node(ap, f"{where}.additionalProperties", file_name)
    elif "additionalProperties" in node and ap is not False:
        raise SchemaLoadError(f"{file_name}: {where}.additionalProperties must be false or a schema")
    for key in ("if", "then", "else", "not"):
        if key in node:
            _check_schema_node(node[key], f"{where}.{key}", file_name)


class Schemas:
    """The three documentation JSON Schemas, loaded once from disk; the single source of the checker's rules."""

    def __init__(self, schema_dir: Path | str | None = None):
        self.schema_dir = Path(schema_dir) if schema_dir is not None else DEFAULT_SCHEMA_DIR
        loaded: dict[str, dict[str, Any]] = {}
        for name, file_name in SCHEMA_FILES.items():
            path = self.schema_dir / file_name
            try:
                raw = path.read_bytes().decode("utf-8")
                data = json.loads(raw)
            except FileNotFoundError as e:
                raise SchemaLoadError(f"schema file missing: {path}") from e
            except (OSError, UnicodeDecodeError) as e:
                raise SchemaLoadError(f"schema file unreadable: {path}: {e}") from e
            except json.JSONDecodeError as e:
                raise SchemaLoadError(f"schema file malformed: {path}: line {e.lineno} col {e.colno}: {e.msg}") from e
            _check_schema_node(data, "$", file_name)
            if data.get("type") != "object" or not isinstance(data.get("properties"), dict):
                raise SchemaLoadError(f"{file_name}: top level must be an object schema with 'properties'")
            for req in data.get("required", []):
                if req not in data["properties"]:
                    raise SchemaLoadError(f"{file_name}: required key '{req}' is not declared in properties")
            loaded[name] = data
        self.frontmatter = loaded["frontmatter"]
        self.manifest = loaded["manifest"]
        self.releases = loaded["releases"]
        self.version_re = re.compile(self.manifest["properties"]["version"]["pattern"], re.ASCII)
        self.stable_version_re = re.compile(self.releases["properties"]["latest_stable"]["pattern"], re.ASCII)
        for need in ("id", "lang", "source_hash"):
            if need not in self.frontmatter["properties"]:
                raise SchemaLoadError(f"{SCHEMA_FILES['frontmatter']}: property '{need}' is required by the checker")
        if "pattern" not in self.frontmatter["properties"]["id"]:
            raise SchemaLoadError(f"{SCHEMA_FILES['frontmatter']}: property 'id' needs a pattern")
        if not isinstance(self.frontmatter["properties"]["lang"].get("enum"), list):
            raise SchemaLoadError(f"{SCHEMA_FILES['frontmatter']}: property 'lang' needs an enum")
        self.page_id_re = re.compile(self.frontmatter["properties"]["id"]["pattern"], re.ASCII)
        self.langs = list(self.frontmatter["properties"]["lang"]["enum"])

    def validate(self, value: Any, schema: dict[str, Any], file: str, root_none_absent: bool = False) -> list[ValidationError]:
        errors: list[ValidationError] = []
        self._validate(value, schema, [], file, errors, root_none_absent)
        return errors

    # -- engine ---------------------------------------------------------------------------------
    @staticmethod
    def _field(path: list[str]) -> str | None:
        return ".".join(path) if path else None

    def _err(self, errors: list[ValidationError], file: str, path: list[str], code: str, message: str) -> None:
        errors.append(ValidationError(code=code, file=file, field=self._field(path), message=message))

    @staticmethod
    def _present(obj: dict[str, Any], key: str, none_absent: bool) -> bool:
        return key in obj and not (none_absent and obj[key] is None)

    def _matches(self, value: Any, schema: dict[str, Any], none_absent: bool) -> bool:
        scratch: list[ValidationError] = []
        self._validate(value, schema, [], "", scratch, none_absent)
        return not scratch

    def _validate(self, value: Any, schema: dict[str, Any], path: list[str], file: str,
                  errors: list[ValidationError], none_absent: bool = False) -> None:
        name = self._field(path) or "<root>"
        if "type" in schema:
            types = schema["type"] if isinstance(schema["type"], list) else [schema["type"]]
            if not any(_JSON_TYPES[t](value) for t in types):
                self._err(errors, file, path, "ERR_WRONG_TYPE",
                          f"Field '{name}' must be {' or '.join(types)}, got {type(value).__name__}")
                return
        if value is None:
            return  # null accepted by the type check above
        id_field = bool(path) and (path[0] in _ID_FIELDS or path[-1] in _ID_FIELDS)
        bad = "ERR_INVALID_ID" if id_field else "ERR_INVALID_VALUE"
        if "const" in schema and value != schema["const"]:
            self._err(errors, file, path, "ERR_INVALID_VALUE", f"Field '{name}' must be exactly {schema['const']!r}, got {value!r}")
        if "enum" in schema and value not in schema["enum"]:
            self._err(errors, file, path, "ERR_INVALID_VALUE", f"Field '{name}' must be one of {sorted(map(str, schema['enum']))}, got {value!r}")
        if isinstance(value, str):
            if "pattern" in schema and not re.fullmatch(schema["pattern"], value, re.ASCII):
                self._err(errors, file, path, bad, f"Field '{name}' value '{value}' does not match required pattern '{schema['pattern']}'")
            if "minLength" in schema and len(value) < schema["minLength"]:
                self._err(errors, file, path, bad, f"Field '{name}' must have at least {schema['minLength']} Unicode characters (length is {len(value)})")
            if "maxLength" in schema and len(value) > schema["maxLength"]:
                self._err(errors, file, path, bad, f"Field '{name}' must have at most {schema['maxLength']} Unicode characters (length is {len(value)})")
        if isinstance(value, list):
            if "minItems" in schema and len(value) < schema["minItems"]:
                self._err(errors, file, path, "ERR_INVALID_VALUE", f"Field '{name}' needs at least {schema['minItems']} items")
            if "maxItems" in schema and len(value) > schema["maxItems"]:
                self._err(errors, file, path, "ERR_ARRAY_TOO_LARGE", f"Field '{name}' exceeds maximum array size of {schema['maxItems']}")
            if schema.get("uniqueItems"):
                seen: set[str] = set()
                for item in value:
                    key = json.dumps(item, sort_keys=True, default=repr)
                    if key in seen:
                        self._err(errors, file, path, "ERR_ARRAY_ITEM_DUPLICATE", f"Duplicate item {item!r} in '{name}' array")
                    seen.add(key)
            if "items" in schema:
                for item in value:
                    self._validate(item, schema["items"], path, file, errors)
        if isinstance(value, dict):
            props = schema.get("properties", {})
            ap = schema.get("additionalProperties", True)
            for req in schema.get("required", []):
                if not self._present(value, req, none_absent):
                    self._err(errors, file, path + [req], "ERR_MISSING_REQUIRED_KEY", f"Missing required key '{req}'" + (f" in '{name}'" if path else ""))
            for key, sub in value.items():
                if key in props:
                    if not (none_absent and sub is None):
                        self._validate(sub, props[key], path + [key], file, errors)
                elif ap is False:
                    self._err(errors, file, path + [key], "ERR_UNKNOWN_KEY",
                              f"Unknown key '{key}'. Allowed keys: {sorted(props)}")
                elif isinstance(ap, dict):
                    self._validate(sub, ap, path + [key], file, errors)
        # A conditional whose tested keys are absent is skipped: the missing keys are already reported as
        # required, and a vacuous "if" would pile a misleading then/else error on top of them.
        if_keys = schema.get("if", {}).get("properties", {}) if isinstance(schema.get("if"), dict) else {}
        if "if" in schema and isinstance(value, dict) and all(self._present(value, k, none_absent) for k in if_keys):
            branch = schema.get("then") if self._matches(value, schema["if"], none_absent) else schema.get("else")
            if branch is not None:
                self._validate_branch(value, branch, path, file, errors, none_absent)
        if "not" in schema and isinstance(value, dict):
            self._validate_branch(value, {"not": schema["not"]}, path, file, errors, none_absent)

    def _validate_branch(self, value: dict[str, Any], branch: dict[str, Any], path: list[str], file: str,
                         errors: list[ValidationError], none_absent: bool) -> None:
        """A then/else/not branch: required -> dedicated 'required' code, not.required -> dedicated 'forbidden' code."""
        for req in branch.get("required", []):
            if not self._present(value, req, none_absent):
                code = _REQUIRED_CODES.get(req, "ERR_MISSING_REQUIRED_KEY")
                self._err(errors, file, path + [req], code, f"Field '{req}' is required here")
        if "not" in branch:
            sub = branch["not"]
            if self._matches(value, sub, none_absent):
                forbidden = sub.get("required", [])
                for key in forbidden:
                    code = _FORBIDDEN_CODES.get(key, "ERR_INVALID_VALUE")
                    self._err(errors, file, path + [key], code, f"Field '{key}' is forbidden here")
                if not forbidden:
                    self._err(errors, file, path, "ERR_INVALID_VALUE", "Value matches a forbidden schema")
        rest = {k: v for k, v in branch.items() if k not in ("required", "not")}
        if rest:
            self._validate(value, rest, path, file, errors, none_absent)


class StrictYamlParser:
    """Strict indentation-aware YAML front-matter parser with bounds and duplicate key rejection."""

    def __init__(self, text: str, file_path: str):
        self.text = text
        self.file_path = file_path
        self.lines = text.splitlines()

    def parse(self) -> tuple[dict[str, Any], list[ValidationError]]:
        errors: list[ValidationError] = []

        # Check for forbidden YAML features across all lines first
        for idx, line in enumerate(self.lines, start=1):
            stripped = line.strip()
            if stripped.startswith("#") or not stripped:
                continue

            # Strip quoted string literals and comments so scanning runs on unquoted text only
            unquoted = re.sub(r'"([^"\\]|\\.)*"', '""', line)
            unquoted = re.sub(r"'([^'\\]|\\.)*'", "''", unquoted)
            if " #" in unquoted:
                unquoted = unquoted.split(" #", 1)[0]
            unquoted_stripped = unquoted.strip()

            # Merge keys <<:
            if re.search(r"^\s*<<\s*:", unquoted) or "<<" in unquoted_stripped:
                errors.append(ValidationError(
                    code="ERR_YAML_FORBIDDEN_FEATURE",
                    file=self.file_path,
                    line=idx,
                    message="YAML merge keys ('<<') are forbidden in documentation front matter",
                ))
            # Custom tags !tag
            if re.search(r"(?<!\w)![a-zA-Z0-9_-]+", unquoted_stripped):
                errors.append(ValidationError(
                    code="ERR_YAML_FORBIDDEN_FEATURE",
                    file=self.file_path,
                    line=idx,
                    message="YAML custom tags ('!tag') are forbidden in documentation front matter",
                ))
            # Anchors &foo or Aliases *foo
            if re.search(r"(?<!\w)[&*][a-zA-Z0-9_-]+", unquoted_stripped):
                errors.append(ValidationError(
                    code="ERR_YAML_FORBIDDEN_FEATURE",
                    file=self.file_path,
                    line=idx,
                    message="YAML anchors ('&') and aliases ('*') are forbidden in documentation front matter",
                ))

            # Indentation depth check
            indent = len(line) - len(line.lstrip(" "))
            if indent > MAX_YAML_DEPTH * 2:
                errors.append(ValidationError(
                    code="ERR_YAML_NESTING_TOO_DEEP",
                    file=self.file_path,
                    line=idx,
                    message=f"YAML indentation level {indent // 2} exceeds maximum nesting depth of {MAX_YAML_DEPTH}",
                ))

            # Bracket/brace nesting depth check in flow constructs
            b_depth = 0
            max_b_depth = 0
            for ch in unquoted:
                if ch in "[{":
                    b_depth += 1
                    if b_depth > max_b_depth:
                        max_b_depth = b_depth
                elif ch in "]}":
                    b_depth = max(0, b_depth - 1)
            if max_b_depth > MAX_YAML_DEPTH:
                errors.append(ValidationError(
                    code="ERR_YAML_NESTING_TOO_DEEP",
                    file=self.file_path,
                    line=idx,
                    message=f"Bracket nesting depth {max_b_depth} exceeds maximum depth of {MAX_YAML_DEPTH}",
                ))

        if errors:
            return {}, errors

        # Parse lines into structured dictionary
        result: dict[str, Any] = {}
        seen_keys: set[str] = set()
        i = 0
        total = len(self.lines)

        while i < total:
            line = self.lines[i]
            line_num = i + 1
            stripped = line.strip()

            if not stripped or stripped.startswith("#"):
                i += 1
                continue

            # Check for multiple documents separator
            if stripped == "---":
                errors.append(ValidationError(
                    code="ERR_MULTIPLE_DOCUMENTS",
                    file=self.file_path,
                    line=line_num,
                    message="Multiple YAML documents ('---') are forbidden within front matter",
                ))
                i += 1
                continue

            # Key-value at top level (indent == 0)
            if line.startswith(" ") or line.startswith("\t"):
                # Top level must start at indent 0
                errors.append(ValidationError(
                    code="ERR_WRONG_TYPE",
                    file=self.file_path,
                    line=line_num,
                    message=f"Unexpected indented line at top level: {line}",
                ))
                i += 1
                continue

            if ":" not in line:
                errors.append(ValidationError(
                    code="ERR_WRONG_TYPE",
                    file=self.file_path,
                    line=line_num,
                    message=f"Malformed key-value line: {line}",
                ))
                i += 1
                continue

            key_part, rest = line.split(":", 1)
            key = key_part.strip()
            rest = rest.strip()

            if key in seen_keys:
                errors.append(ValidationError(
                    code="ERR_DUPLICATE_KEY",
                    file=self.file_path,
                    line=line_num,
                    field=key,
                    message=f"Duplicate key '{key}' found in front matter mapping",
                ))
            seen_keys.add(key)

            if rest:
                # Inline scalar or flow list/dict
                val, parse_err = self._parse_scalar_or_flow(rest, line_num, key)
                if parse_err:
                    errors.append(parse_err)
                result[key] = val
                i += 1
            else:
                # Block structure: list or dict
                val, next_i, block_errs = self._parse_block(i + 1, 2, key)
                errors.extend(block_errs)
                result[key] = val
                i = next_i

        return result, errors

    def _parse_scalar_or_flow(self, text: str, line_num: int, field: str) -> tuple[Any, ValidationError | None]:
        text = text.strip()
        # Remove trailing comments if not quoted
        if not (text.startswith('"') or text.startswith("'")):
            if " #" in text:
                text = text.split(" #", 1)[0].strip()

        # Flow list [ ... ]
        if text.startswith("["):
            if not text.endswith("]"):
                return [], ValidationError(
                    code="ERR_WRONG_TYPE",
                    file=self.file_path,
                    line=line_num,
                    field=field,
                    message=f"Unclosed flow list for '{field}': {text}",
                )
            try:
                # Use json.loads for standard JSON/YAML flow lists
                val = json.loads(text)
                return val, None
            except json.JSONDecodeError as e:
                return [], ValidationError(
                    code="ERR_WRONG_TYPE",
                    file=self.file_path,
                    line=line_num,
                    field=field,
                    message=f"Malformed flow list for '{field}': {text} (line {e.lineno} col {e.colno}); {FLOW_STRICT_JSON_HINT}",
                )

        # Flow dict { ... }
        if text.startswith("{"):
            if not text.endswith("}"):
                return {}, ValidationError(
                    code="ERR_WRONG_TYPE",
                    file=self.file_path,
                    line=line_num,
                    field=field,
                    message=f"Unclosed flow mapping for '{field}': {text}",
                )
            try:
                val = json.loads(text)
                return val, None
            except json.JSONDecodeError as e:
                return {}, ValidationError(
                    code="ERR_WRONG_TYPE",
                    file=self.file_path,
                    line=line_num,
                    field=field,
                    message=f"Malformed flow mapping for '{field}': {text} (line {e.lineno} col {e.colno}); {FLOW_STRICT_JSON_HINT}",
                )

        # Quoted string
        if (text.startswith('"') and text.endswith('"')) or (text.startswith("'") and text.endswith("'")):
            return text[1:-1], None

        # Booleans
        if text.lower() == "true":
            return True, None
        if text.lower() == "false":
            return False, None

        # Null
        if text.lower() in ("null", "~"):
            return None, None

        # Integer: single '0' or non-zero digit followed by digits (up to 18 digits to avoid overflow)
        if text == "0" or (re.match(r"^-?[1-9]\d*$", text) and len(text.lstrip("-")) <= 18):
            return int(text), None

        # Float
        if re.match(r"^-?\d+\.\d+$", text):
            return float(text), None

        # Bare string
        return text, None

    def _parse_block(self, start_idx: int, expected_indent: int, field: str) -> tuple[Any, int, list[ValidationError]]:
        errors: list[ValidationError] = []
        i = start_idx
        total = len(self.lines)

        # Look ahead to see if it's a sequence or mapping
        while i < total and (not self.lines[i].strip() or self.lines[i].strip().startswith("#")):
            i += 1

        if i >= total:
            return None, i, errors

        first_line = self.lines[i]
        first_indent = len(first_line) - len(first_line.lstrip(" "))
        if first_indent < expected_indent:
            # Empty block
            return None, i, errors

        first_stripped = first_line.strip()
        if first_stripped.startswith("-"):
            # Block sequence
            items: list[Any] = []
            while i < total:
                line = self.lines[i]
                line_num = i + 1
                stripped = line.strip()
                if not stripped or stripped.startswith("#"):
                    i += 1
                    continue

                indent = len(line) - len(line.lstrip(" "))
                if indent < first_indent:
                    break

                if stripped.startswith("-"):
                    item_text = stripped[1:].strip()
                    if ":" in item_text:
                        # Sequence item is a mapping (e.g. - model: x, method: y)
                        item_map: dict[str, Any] = {}
                        seen_item_keys: set[str] = set()
                        k, v = item_text.split(":", 1)
                        k = k.strip()
                        val, err = self._parse_scalar_or_flow(v, line_num, k)
                        if err:
                            errors.append(err)
                        item_map[k] = val
                        seen_item_keys.add(k)
                        i += 1
                        # Collect continuation lines for this item mapping
                        while i < total:
                            sub_line = self.lines[i]
                            sub_num = i + 1
                            sub_stripped = sub_line.strip()
                            if not sub_stripped or sub_stripped.startswith("#"):
                                i += 1
                                continue
                            sub_indent = len(sub_line) - len(sub_line.lstrip(" "))
                            if sub_indent <= first_indent or sub_stripped.startswith("-"):
                                break
                            if ":" in sub_stripped:
                                sk, sv = sub_stripped.split(":", 1)
                                sk = sk.strip()
                                if sk in seen_item_keys:
                                    errors.append(ValidationError(
                                        code="ERR_DUPLICATE_KEY",
                                        file=self.file_path,
                                        line=sub_num,
                                        field=sk,
                                        message=f"Duplicate key '{sk}' in sequence item",
                                    ))
                                seen_item_keys.add(sk)
                                sval, serr = self._parse_scalar_or_flow(sv, sub_num, sk)
                                if serr:
                                    errors.append(serr)
                                item_map[sk] = sval
                            i += 1
                        items.append(item_map)
                    else:
                        val, err = self._parse_scalar_or_flow(item_text, line_num, field)
                        if err:
                            errors.append(err)
                        items.append(val)
                        i += 1
                else:
                    break
            return items, i, errors
        else:
            # Block mapping
            block_map: dict[str, Any] = {}
            seen_block_keys: set[str] = set()
            while i < total:
                line = self.lines[i]
                line_num = i + 1
                stripped = line.strip()
                if not stripped or stripped.startswith("#"):
                    i += 1
                    continue

                indent = len(line) - len(line.lstrip(" "))
                if indent < first_indent:
                    break

                if ":" in stripped:
                    k, v = stripped.split(":", 1)
                    k = k.strip()
                    if k in seen_block_keys:
                        errors.append(ValidationError(
                            code="ERR_DUPLICATE_KEY",
                            file=self.file_path,
                            line=line_num,
                            field=k,
                            message=f"Duplicate key '{k}' in nested mapping",
                        ))
                    seen_block_keys.add(k)
                    v = v.strip()
                    if v:
                        val, err = self._parse_scalar_or_flow(v, line_num, k)
                        if err:
                            errors.append(err)
                        block_map[k] = val
                        i += 1
                    else:
                        sub_val, next_i, sub_errs = self._parse_block(i + 1, indent + 2, k)
                        errors.extend(sub_errs)
                        block_map[k] = sub_val
                        i = next_i
                else:
                    i += 1
            return block_map, i, errors


class DocSiteValidator:
    """Validates documentation front matter, headings, anchors, manifests, and translation parity."""

    def __init__(self, root: Path | None = None, allow_empty_sources: bool = False,
                 schema_dir: Path | str | None = None):
        self.root = (root or Path(__file__).resolve().parent.parent).resolve()
        self.allow_empty_sources = allow_empty_sources
        # Raises SchemaLoadError when docs/schema/*.json is missing, unreadable or malformed (never falls back).
        self.schemas = Schemas(schema_dir)

    def validate_file(self, file_path: Path | str) -> tuple[dict[str, Any] | None, str | None, list[ValidationError]]:
        """Validates a single markdown documentation page (size, front matter, anchors)."""
        p = Path(file_path).resolve()
        rel_str = str(p.relative_to(self.root)) if p.is_relative_to(self.root) else str(p)
        errors: list[ValidationError] = []

        if not p.is_file():
            return None, None, [ValidationError(code="ERR_FILE_NOT_FOUND", file=rel_str, message=f"File not found: {p}")]

        file_size = p.stat().st_size
        if file_size > MAX_FILE_BYTES:
            errors.append(ValidationError(
                code="ERR_FILE_TOO_LARGE",
                file=rel_str,
                message=f"File size {file_size} bytes exceeds maximum limit of {MAX_FILE_BYTES} bytes (1 MiB)",
            ))
            return None, None, errors

        try:
            content = p.read_bytes().decode("utf-8")
        except UnicodeDecodeError as e:
            errors.append(ValidationError(
                code="ERR_ENCODING",
                file=rel_str,
                message=f"File is not valid UTF-8: {e}",
            ))
            return None, None, errors
        except OSError as e:
            errors.append(ValidationError(
                code="ERR_FILE_NOT_FOUND",
                file=rel_str,
                message=f"Cannot read file: {e}",
            ))
            return None, None, errors

        # Front matter extraction
        if not content.startswith("---"):
            errors.append(ValidationError(
                code="ERR_FRONTMATTER_MISSING",
                file=rel_str,
                line=1,
                message="File missing opening front matter delimiter '---'",
            ))
            return None, None, errors

        # Find closing delimiter
        closing_match = re.search(r"^---\s*$", content[3:], re.MULTILINE)
        if not closing_match:
            errors.append(ValidationError(
                code="ERR_FRONTMATTER_UNCLOSED",
                file=rel_str,
                line=1,
                message="Front matter missing closing delimiter '---'",
            ))
            return None, None, errors

        fm_end = closing_match.start() + 3
        fm_text = content[3:fm_end]
        body_text = content[closing_match.end() + 3:]
        if body_text.startswith("\n"):
            body_text = body_text[1:]

        # Front matter size limit (32 KiB)
        fm_bytes = len(fm_text.encode("utf-8"))
        if fm_bytes > MAX_FRONTMATTER_BYTES:
            errors.append(ValidationError(
                code="ERR_FRONTMATTER_TOO_LARGE",
                file=rel_str,
                line=1,
                message=f"Front matter size {fm_bytes} bytes exceeds maximum limit of {MAX_FRONTMATTER_BYTES} bytes (32 KiB)",
            ))
            return None, None, errors

        # Parse front matter YAML with strict parser
        parser = StrictYamlParser(fm_text, rel_str)
        fm_dict, parse_errors = parser.parse()
        errors.extend(parse_errors)

        if not parse_errors:
            # Validate schema constraints on parsed dictionary
            schema_errors = self._validate_frontmatter_schema(fm_dict, rel_str)
            errors.extend(schema_errors)

        # Validate heading anchors and disallowed HTML in body
        _, anchor_errors = self.extract_and_validate_anchors(body_text, rel_str)
        errors.extend(anchor_errors)

        return (fm_dict if not parse_errors else None), body_text, errors

    def _validate_frontmatter_schema(self, fm: dict[str, Any], file_path: str) -> list[ValidationError]:
        """Validates a parsed front-matter mapping against docs/schema/frontmatter.v1.schema.json."""
        errors = self.schemas.validate(fm, self.schemas.frontmatter, file_path, root_none_absent=True)

        # Page language must agree with the source location (a path rule the schema cannot express).
        lang = fm.get("lang")
        if isinstance(lang, str) and lang in self.schemas.langs:
            norm_path = file_path.replace("\\", "/")
            expected = None
            if "/id/" in norm_path or norm_path.startswith("docs/i18n/id/"):
                expected = "id"
            elif "/en/" in norm_path or norm_path.startswith("docs/user/"):
                expected = "en"
            if expected is not None and lang != expected:
                errors.append(ValidationError(
                    code="ERR_INVALID_VALUE",
                    file=file_path,
                    field="lang",
                    message=f"Page lang '{lang}' disagrees with source location '{file_path}' (expected '{expected}')",
                ))
        return errors

    def extract_and_validate_anchors(self, body_text: str | None, file_path: str) -> tuple[list[str], list[ValidationError]]:
        """Lints explicit ASCII section anchors on level 2-3 headings and checks for forbidden HTML."""
        if body_text is None:
            return [], []

        errors: list[ValidationError] = []
        anchors: list[str] = []
        seen_anchors: set[str] = set()

        body_text, unfinished = strip_html_comments(body_text)
        if unfinished is not None:
            errors.append(ValidationError(
                code="ERR_FORBIDDEN_RAW_HTML", file=file_path, line=unfinished,
                message="Unclosed HTML comment",
            ))
        lines = body_text.splitlines()
        total_lines = len(lines)
        anchor_lines: set[int] = set()

        # Step 1: Detect and lint heading anchors
        active_lines = {number - 1 for number, _ in prose_lines(body_text)}
        for idx in range(total_lines):
            if idx not in active_lines:
                continue
            line = lines[idx]
            line_num = idx + 1
            stripped = line.strip()

            atx = re.match(r'^ {0,3}#{2,3}(?:[ \t]+|$)', line)
            setext = idx + 1 < total_lines and re.fullmatch(r' {0,3}-+[ \t]*', lines[idx + 1]) and stripped
            if atx or setext:
                # Level 2 or 3 heading. Check preceding line(s)
                # Look backwards for preceding non-empty line
                prev_idx = idx - 1
                while prev_idx >= 0 and not lines[prev_idx].strip():
                    prev_idx -= 1

                if prev_idx < 0:
                    errors.append(ValidationError(
                        code="ERR_MISSING_HEADING_ANCHOR",
                        file=file_path,
                        line=line_num,
                        message=f"Heading '{stripped}' missing explicit '<a id=\"...\"></a>' anchor on preceding line",
                    ))
                    continue

                prev_line = lines[prev_idx].strip()
                m = ANCHOR_TAG_RE.match(prev_line)
                if not m:
                    # Check if it was an anchor with invalid syntax/ID
                    if "<a " in prev_line:
                        id_m = re.search(r'id="([^"]+)"', prev_line)
                        if id_m:
                            bad_id = id_m.group(1)
                            if not ANCHOR_ID_RE.match(bad_id):
                                errors.append(ValidationError(
                                    code="ERR_INVALID_ANCHOR_ID",
                                    file=file_path,
                                    line=prev_idx + 1,
                                    message=f"Invalid anchor ID '{bad_id}': must match '^[a-z0-9][a-z0-9-]*$'",
                                ))
                                anchor_lines.add(prev_idx)
                                continue
                    errors.append(ValidationError(
                        code="ERR_MISSING_HEADING_ANCHOR",
                        file=file_path,
                        line=line_num,
                        message=f"Heading '{stripped}' missing explicit '<a id=\"...\"></a>' anchor on preceding line",
                    ))
                else:
                    anchor_id = m.group(1)
                    anchor_lines.add(prev_idx)

                    if not ANCHOR_ID_RE.match(anchor_id):
                        errors.append(ValidationError(
                            code="ERR_INVALID_ANCHOR_ID",
                            file=file_path,
                            line=prev_idx + 1,
                            message=f"Invalid anchor ID '{anchor_id}': must match '^[a-z0-9][a-z0-9-]*$'",
                        ))
                    elif anchor_id in seen_anchors:
                        errors.append(ValidationError(
                            code="ERR_DUPLICATE_ANCHOR_ID",
                            file=file_path,
                            line=prev_idx + 1,
                            message=f"Duplicate anchor ID '{anchor_id}' in document",
                        ))
                    else:
                        seen_anchors.add(anchor_id)
                        anchors.append(anchor_id)

        # Step 2: Check for forbidden raw HTML in Markdown body
        # Only <a id="..."></a> before headings and HTML comments <!-- ... --> are allowed.
        html_prose = list(body_text)
        for link in extract_markdown_links(body_text):
            if link.start > 0 and body_text[link.start - 1] == '<' and body_text[link.end:link.end + 1] == '>':
                html_prose[link.start - 1:link.end + 1] = [' '] * (link.end - link.start + 2)
        html_lines = ''.join(html_prose).splitlines()
        for idx in range(total_lines):
            if idx not in active_lines or idx in anchor_lines:
                continue
            line_num = idx + 1
            clean_line = re.sub(r'`+[^`]*`+', '', html_lines[idx])
            clean_line = re.sub(r'<(?:[A-Za-z][A-Za-z0-9+.-]*:[^<>\s]*|[^<>\s]+@[^<>\s]+)>', '', clean_line)
            for m in HTML_TAG_RE.finditer(clean_line):
                tag_content = m.group(0)
                errors.append(ValidationError(
                    code="ERR_FORBIDDEN_RAW_HTML",
                    file=file_path,
                    line=line_num,
                    message=f"Raw HTML '{tag_content}' is forbidden in authored prose (only explicit heading anchors are permitted)",
                ))

        return anchors, errors

    def compute_source_hash(self, en_frontmatter: dict[str, Any], en_body: str) -> str:
        """Computes deterministic SHA-256 source hash from English front matter and body (ADR 0043 §2)."""
        semantic_dict = {
            k: v for k, v in en_frontmatter.items()
            if k not in ("lang", "version", "source_hash")
        }
        meta_json_bytes = json.dumps(
            semantic_dict,
            sort_keys=True,
            separators=(",", ":"),
            ensure_ascii=False,
        ).encode("utf-8")

        normalized_body = en_body.replace("\r\n", "\n").replace("\r", "\n")
        body_bytes = normalized_body.encode("utf-8")

        hash_input = body_bytes + b"\x00" + meta_json_bytes
        return hashlib.sha256(hash_input).hexdigest().lower()

    def validate_translation_pair(
        self,
        en_frontmatter: dict[str, Any],
        en_body: str,
        en_anchors: list[str],
        id_frontmatter: dict[str, Any],
        id_anchors: list[str],
        id_file_path: str,
    ) -> list[ValidationError]:
        """Validates translation source hash and explicit anchor parity against canonical English."""
        errors: list[ValidationError] = []

        expected_hash = self.compute_source_hash(en_frontmatter, en_body)
        actual_hash = id_frontmatter.get("source_hash")

        if actual_hash != expected_hash:
            errors.append(ValidationError(
                code="ERR_SOURCE_HASH_MISMATCH",
                file=id_file_path,
                field="source_hash",
                message=f"Translation source_hash mismatch: expected {expected_hash}, got {actual_hash}",
            ))

        en_set = set(en_anchors)
        id_set = set(id_anchors)
        if en_set != id_set:
            diff_missing = sorted(en_set - id_set)
            diff_extra = sorted(id_set - en_set)
            errors.append(ValidationError(
                code="ERR_ANCHOR_SET_MISMATCH",
                file=id_file_path,
                message=f"Translation explicit anchor set differs from English source: missing {diff_missing}, extra {diff_extra}",
            ))

        return errors

    def validate_releases(self, releases_path: Path | str) -> list[ValidationError]:
        """Validates global releases.json schema and release references (ADR 0043 §2)."""
        p = Path(releases_path).resolve()
        rel_str = str(p.relative_to(self.root)) if p.is_relative_to(self.root) else str(p)
        errors: list[ValidationError] = []

        if not p.is_file():
            return [ValidationError(code="ERR_FILE_NOT_FOUND", file=rel_str, message=f"Releases file not found: {p}")]

        try:
            content = p.read_bytes().decode("utf-8")
        except UnicodeDecodeError as e:
            return [ValidationError(code="ERR_ENCODING", file=rel_str, message=f"Releases file is not valid UTF-8: {e}")]
        except OSError as e:
            return [ValidationError(code="ERR_FILE_NOT_FOUND", file=rel_str, message=f"Cannot read releases file: {e}")]

        try:
            data = json.loads(content)
        except json.JSONDecodeError as e:
            return [ValidationError(code="ERR_WRONG_TYPE", file=rel_str, message=f"Malformed releases JSON at line {e.lineno} col {e.colno}: {e.msg}")]

        if not isinstance(data, dict):
            return [ValidationError(code="ERR_WRONG_TYPE", file=rel_str, message="Releases top-level must be a JSON object")]

        errors.extend(self.schemas.validate(data, self.schemas.releases, rel_str))

        rel_list = data.get("releases")
        if isinstance(rel_list, list):
            for r_entry in rel_list:
                if not isinstance(r_entry, dict):
                    continue
                mp = r_entry.get("manifest_path")
                if isinstance(mp, str):
                    mp_path = (self.root / mp).resolve()
                    if not mp_path.is_file():
                        errors.append(ValidationError(code="ERR_FILE_NOT_FOUND", file=rel_str, field="releases.manifest_path", message=f"Release manifest '{mp}' not found"))

        return errors

    def validate_manifest(self, manifest_path: Path | str) -> list[ValidationError]:
        """Validates publication manifest, every referenced source, and the sibling releases.json.

        releases.json is mandatory next to a manifest (ADR 0043 §2); it is checked on every path out of the
        manifest check, including the early returns for unreadable or malformed manifests.
        """
        p = Path(manifest_path).resolve()
        errors = self._validate_manifest_core(p)
        errors.extend(self.validate_releases(p.parent / "releases.json"))
        return errors

    def _validate_manifest_core(self, manifest_path: Path) -> list[ValidationError]:
        p = manifest_path
        rel_str = str(p.relative_to(self.root)) if p.is_relative_to(self.root) else str(p)
        errors: list[ValidationError] = []

        if not p.is_file():
            return [ValidationError(code="ERR_FILE_NOT_FOUND", file=rel_str, message=f"Manifest file not found: {p}")]

        try:
            content = p.read_bytes().decode("utf-8")
        except UnicodeDecodeError as e:
            return errors + [ValidationError(code="ERR_ENCODING", file=rel_str, message=f"Manifest is not valid UTF-8: {e}")]
        except OSError as e:
            return errors + [ValidationError(code="ERR_FILE_NOT_FOUND", file=rel_str, message=f"Cannot read manifest: {e}")]

        try:
            def check_dup(pairs):
                res = {}
                seen_in_obj: set[str] = set()
                for k, v in pairs:
                    if k in seen_in_obj:
                        errors.append(ValidationError(
                            code="ERR_DUPLICATE_KEY",
                            file=rel_str,
                            field=k,
                            message=f"Duplicate key '{k}' in manifest object",
                        ))
                    seen_in_obj.add(k)
                    res[k] = v
                return res

            manifest = json.loads(content, object_pairs_hook=check_dup)
        except json.JSONDecodeError as e:
            return errors + [ValidationError(
                code="ERR_WRONG_TYPE",
                file=rel_str,
                message=f"Manifest JSON syntax error at line {e.lineno} col {e.colno}: {e.msg}",
            )]

        if not isinstance(manifest, dict):
            return errors + [ValidationError(
                code="ERR_WRONG_TYPE",
                file=rel_str,
                message="Manifest top-level must be a JSON object",
            )]

        # Required keys, types, enums, patterns and unknown keys all come from manifest.v1.schema.json
        errors.extend(self.schemas.validate(manifest, self.schemas.manifest, rel_str))

        manifest_version = manifest.get("version")

        sources = manifest.get("sources")
        if not isinstance(sources, list):
            return errors  # wrong type or missing: already reported against the schema above

        if len(sources) == 0 and not self.allow_empty_sources:
            errors.append(ValidationError(
                code="ERR_EMPTY_SOURCES",
                file=rel_str,
                field="sources",
                message="Manifest 'sources' list is empty; must declare published sources or pass --allow-empty-sources",
            ))

        # Types and patterns of translation_exemptions / page_aliases were checked against the schema above;
        # here only well-formed entries are used so a malformed one cannot crash the graph checks.
        raw_exemptions = manifest.get("translation_exemptions", [])
        translation_exemptions = {e for e in raw_exemptions if isinstance(e, str)} if isinstance(raw_exemptions, list) else set()

        raw_aliases = manifest.get("page_aliases", {})
        page_aliases: dict[str, str] = {}
        if isinstance(raw_aliases, dict):
            for old_id, target_id in raw_aliases.items():
                if not self.schemas.page_id_re.fullmatch(old_id):
                    errors.append(ValidationError(
                        code="ERR_INVALID_ID",
                        file=rel_str,
                        field="page_aliases",
                        message=f"Manifest page alias key '{old_id}' is not a valid page ID",
                    ))
                if isinstance(target_id, str):
                    page_aliases[old_id] = target_id

        # Publication boundary check on sources
        clean_sources: list[Path] = []
        for src in sources:
            if not isinstance(src, str):
                errors.append(ValidationError(
                    code="ERR_WRONG_TYPE",
                    file=rel_str,
                    field="sources",
                    message=f"Source entry must be string, got {type(src).__name__}",
                ))
                continue
            src_str = str(src)
            # Traversal or forbidden paths check
            if ".." in src_str or src_str.startswith("/"):
                errors.append(ValidationError(
                    code="ERR_PUBLICATION_BOUNDARY",
                    file=rel_str,
                    message=f"Source path '{src_str}' contains path traversal or absolute path",
                ))
                continue

            src_path = (self.root / src_str).resolve()
            if not src_path.is_relative_to(self.root):
                errors.append(ValidationError(
                    code="ERR_PUBLICATION_BOUNDARY",
                    file=rel_str,
                    message=f"Source path '{src_str}' resolves outside repository root: {src_path}",
                ))
                continue

            rel_resolved = src_path.relative_to(self.root).as_posix()
            for forbidden in EXCLUDED_BOUNDARY_PATTERNS:
                if rel_resolved == forbidden.rstrip("/") or rel_resolved.startswith(forbidden):
                    errors.append(ValidationError(
                        code="ERR_PUBLICATION_BOUNDARY",
                        file=rel_str,
                        message=f"Source path '{src_str}' is inside forbidden internal boundary ('{forbidden}')",
                    ))
                    break
            else:
                if not src_path.is_file():
                    errors.append(ValidationError(
                        code="ERR_FILE_NOT_FOUND",
                        file=src_str,
                        message=f"Source document '{src_str}' declared in manifest does not exist",
                    ))
                else:
                    leak = FORBIDDEN_CONTENT_RE.search(src_path.read_text(encoding="utf-8", errors="replace"))
                    if leak:
                        errors.append(ValidationError(
                            code="ERR_PUBLICATION_CONTENT",
                            file=src_str,
                            message=f"Source '{src_str}' mentions '{leak.group(0)}': Enterprise paths and internal hosts are never published",
                        ))
                    clean_sources.append(src_path)

        # Validate each clean source page
        pages_by_id: dict[str, dict[str, dict[str, Any]]] = {}  # id -> lang -> {fm, body, anchors, file_path}
        all_declared_aliases: dict[str, str] = {}  # old_id -> new_id

        # Merge page_aliases from manifest
        for old_id, new_id in page_aliases.items():
            all_declared_aliases[old_id] = new_id

        for src_path in clean_sources:
            rel_src = str(src_path.relative_to(self.root)) if src_path.is_relative_to(self.root) else str(src_path)
            fm, body, page_errors = self.validate_file(src_path)
            errors.extend(page_errors)
            if fm is None:
                continue

            # Compare page version with manifest build target version (ADR 0043 §2)
            page_version = fm.get("version")
            if page_version is not None and manifest_version is not None and page_version != manifest_version:
                errors.append(ValidationError(
                    code="ERR_VERSION_MISMATCH",
                    file=rel_src,
                    field="version",
                    message=f"Page version '{page_version}' disagrees with manifest build target version '{manifest_version}'",
                ))

            page_id = fm.get("id")
            lang = fm.get("lang")
            if not page_id or not lang:
                continue

            # Duplicate page ID check across manifest
            if page_id not in pages_by_id:
                pages_by_id[page_id] = {}

            if lang in pages_by_id[page_id]:
                prev_file = pages_by_id[page_id][lang]["file_path"]
                errors.append(ValidationError(
                    code="ERR_DUPLICATE_PAGE_ID",
                    file=rel_src,
                    field="id",
                    message=f"Duplicate page ID '{page_id}' for language '{lang}' (already declared in '{prev_file}')",
                ))
            else:
                anchors, _ = self.extract_and_validate_anchors(body, rel_src)
                pages_by_id[page_id][lang] = {
                    "fm": fm,
                    "body": body,
                    "anchors": anchors,
                    "file_path": rel_src,
                }

            # Collect page-level aliases
            page_alias_list = fm.get("aliases")
            for alias in page_alias_list if isinstance(page_alias_list, list) else []:
                if not isinstance(alias, str):
                    continue
                if alias in all_declared_aliases and all_declared_aliases[alias] != page_id:
                    errors.append(ValidationError(
                        code="ERR_ALIAS_COLLISION",
                        file=rel_src,
                        field="aliases",
                        message=f"Alias '{alias}' points to multiple target pages",
                    ))
                all_declared_aliases[alias] = page_id

        # Alias collision, existence, and cycle validation
        real_page_ids = set(pages_by_id.keys())
        for old_alias, target_id in all_declared_aliases.items():
            if old_alias in real_page_ids:
                errors.append(ValidationError(
                    code="ERR_ALIAS_COLLISION",
                    file=rel_str,
                    message=f"Alias '{old_alias}' collides with an existing real page ID",
                ))
            if target_id not in real_page_ids:
                errors.append(ValidationError(
                    code="ERR_INVALID_ALIAS_TARGET",
                    file=rel_str,
                    message=f"Alias '{old_alias}' target '{target_id}' does not exist in published page inventory",
                ))
            # Check for cycles: old_alias -> target_id -> ...
            visited = {old_alias}
            curr = target_id
            while curr in all_declared_aliases:
                if curr in visited:
                    errors.append(ValidationError(
                        code="ERR_ALIAS_CYCLE",
                        file=rel_str,
                        message=f"Alias cycle detected involving '{old_alias}' and '{curr}'",
                    ))
                    break
                visited.add(curr)
                curr = all_declared_aliases[curr]

        # Translation completeness and functional debt check
        for page_id, lang_dict in pages_by_id.items():
            has_en = "en" in lang_dict
            has_id = "id" in lang_dict

            # Check that an Indonesian-only page without English source is rejected (ADR 0043 §2)
            if has_id and not has_en:
                errors.append(ValidationError(
                    code="ERR_MISSING_ENGLISH_SOURCE",
                    file=lang_dict["id"]["file_path"],
                    field="lang",
                    message=f"Page '{page_id}' has an Indonesian translation but no canonical English source (ADR 0043 §2)",
                ))

            en_info = lang_dict.get("en")
            audience = en_info["fm"].get("audience") if en_info else None

            # Functional documentation rules:
            if audience == "functional":
                if page_id in translation_exemptions:
                    errors.append(ValidationError(
                        code="ERR_INVALID_TRANSLATION_EXEMPTION",
                        file=rel_str,
                        field="translation_exemptions",
                        message=f"Functional page '{page_id}' cannot be exempted from translation (ADR 0043 §2)",
                    ))
                if has_en and not has_id:
                    errors.append(ValidationError(
                        code="ERR_MISSING_TRANSLATION",
                        file=en_info["file_path"],
                        field="id",
                        message=f"Functional page '{page_id}' is missing required Indonesian translation",
                    ))
            elif audience == "developer":
                if has_en and not has_id:
                    if page_id not in translation_exemptions:
                        errors.append(ValidationError(
                            code="ERR_MISSING_TRANSLATION",
                            file=en_info["file_path"],
                            field="id",
                            message=f"Developer page '{page_id}' is missing Indonesian translation and is not listed in 'translation_exemptions'",
                        ))

            # Pair validation if both exist
            if has_en and has_id:
                id_info = lang_dict["id"]
                pair_errors = self.validate_translation_pair(
                    en_frontmatter=en_info["fm"],
                    en_body=en_info["body"],
                    en_anchors=en_info["anchors"],
                    id_frontmatter=id_info["fm"],
                    id_anchors=id_info["anchors"],
                    id_file_path=id_info["file_path"],
                )
                errors.extend(pair_errors)

        # Internal link and fragment resolution validation (ADR 0043 §6 item 2)
        self._manifest_version = manifest_version
        self._page_aliases = all_declared_aliases
        raw_anchor_aliases = manifest.get('anchor_aliases', {})
        self._anchor_aliases = raw_anchor_aliases if isinstance(raw_anchor_aliases, dict) else {}
        for page_id, aliases in self._anchor_aliases.items():
            if not isinstance(aliases, dict):
                continue  # The schema already diagnosed this invalid mapping.
            if page_id not in pages_by_id:
                errors.append(ValidationError('ERR_INVALID_ANCHOR_ALIAS', rel_str,
                    f"Anchor aliases name unknown page '{page_id}'", field='anchor_aliases'))
                continue
            for old, target in aliases.items():
                if not ANCHOR_ID_RE.fullmatch(old) or not isinstance(target, str):
                    errors.append(ValidationError('ERR_INVALID_ANCHOR_ALIAS', rel_str,
                        f"Invalid anchor alias '{old}' for page '{page_id}'", field='anchor_aliases'))
                    continue
                visited = {old}
                while target in aliases and target not in visited:
                    visited.add(target)
                    target = aliases[target]
                    if not isinstance(target, str):
                        target = ''
                        break
                if target in visited:
                    errors.append(ValidationError('ERR_ANCHOR_ALIAS_CYCLE', rel_str,
                        f"Anchor alias cycle on page '{page_id}' at '{target}'", field='anchor_aliases'))
                    continue
                for locale, page in pages_by_id[page_id].items():
                    if target not in page['anchors']:
                        errors.append(ValidationError('ERR_INVALID_ANCHOR_ALIAS', rel_str,
                            f"Anchor alias '{old}' target '{target}' missing from page '{page_id}' ({locale})", field='anchor_aliases'))
        errors.extend(self.validate_internal_links(pages_by_id))

        # If sibling releases.json exists, validate it too
        sibling_releases = p.parent / "releases.json"
        if sibling_releases.is_file():
            errors.extend(self.validate_releases(sibling_releases))

        return errors

    def validate_internal_links(
        self,
        pages_by_id: dict[str, dict[str, dict[str, Any]]],
    ) -> list[ValidationError]:
        """Validates all internal Markdown links in published documents against the manifest inventory."""
        errors = []
        inventory = {'pages': {}, 'file_to_page': {}, 'aliases': getattr(self, '_page_aliases', {})}
        for page_id, locales in pages_by_id.items():
            inventory['pages'][page_id] = {}
            for lang, info in locales.items():
                source = info['file_path'].replace('\\', '/')
                inventory['file_to_page'][source] = (page_id, lang)
                aliases = getattr(self, '_anchor_aliases', {}).get(page_id, {})
                # Schema diagnostics already report malformed alias input; never evaluate it.
                inventory['pages'][page_id][lang] = {'anchors': info['anchors'],
                    'anchor_aliases': aliases if isinstance(aliases, dict) else {}}
        for page_id, locales in pages_by_id.items():
            for lang, info in locales.items():
                source = info['file_path'].replace('\\', '/')
                body = info['body'] or ''
                # Source-file line numbers include the front matter delimiter and body offset.
                full = (self.root / source).read_text(encoding='utf-8')
                offset = full.count('\n', 0, len(full) - len(body))
                for link in extract_markdown_links(body):
                    _, _, link_errors = resolve_internal_link(self.root, source, link.target, inventory, lang, getattr(self, '_manifest_version', 'next'))
                    for error in link_errors:
                        error.line = offset + link.line
                    errors.extend(link_errors)
        return errors

    def validate_rendered_paths(self, rendered_path, manifest_path, *, site_dist=False, guides=None):
        """Verify canonical built pages against their manifest-authored heading inventory."""
        path = Path(rendered_path)
        if not path.exists():
            return [ValidationError('ERR_FILE_NOT_FOUND', str(path), f'Rendered HTML path not found: {path}')]
        empty_html = ValidationError('ERR_EMPTY_RENDERED_HTML', str(path), 'Rendered HTML set is empty')
        files = None
        if not site_dist:
            files = [path] if path.is_file() else sorted(path.rglob('*.html'))
            if not files:
                return [empty_html]
        if manifest_path is None:
            option = '--verify-rendered-site' if site_dist else '--verify-rendered-html'
            return [ValidationError('ERR_MANIFEST_REQUIRED', str(path), f'{option} requires --manifest for expected anchors')]
        errors = self.validate_manifest(manifest_path)
        if errors:
            return errors
        manifest = json.loads(Path(manifest_path).read_text(encoding='utf-8'))
        if files is None:
            files = sorted(path.glob(f"*/{manifest['version']}/**/*.html"))
            if not files:
                return [empty_html]
        expected = dict(guides or {})
        for source in manifest['sources']:
            fm, body, page_errors = self.validate_file(self.root / source)
            if page_errors:
                return page_errors
            anchors, _ = self.extract_and_validate_anchors(body, source)
            expected[f"/{fm['lang']}/{manifest['version']}/{fm['id']}/index.html"] = anchors
        matched = set()
        for file in files:
            if site_dist:
                relative_route = '/' + file.relative_to(path).as_posix()
                candidates = [relative_route] if relative_route in expected else []
            else:
                candidates = [route for route in expected if file.resolve().as_posix().endswith(route)]
            if len(candidates) != 1:
                errors.append(ValidationError('ERR_UNMATCHED_RENDERED_PAGE', str(file),
                    'Rendered page does not match one canonical manifest route'))
                continue
            route = candidates[0]
            matched.add(route)
            errors.extend(self.validate_rendered_html(file.read_text(encoding='utf-8'), expected[route], str(file)))
        if path.is_dir():
            for route in expected.keys() - matched:
                errors.append(ValidationError('ERR_MISSING_RENDERED_PAGE', str(path), f'Manifest page missing from rendered HTML: {route}'))
        return errors

    def validate_rendered_html(
        self,
        html_str: str,
        expected_anchors: Optional[list[str]] = None,
        file_path: str = "rendered.html",
    ) -> list[ValidationError]:
        """Acceptance check per ADR 0043 §6 item 2:
        Asserts that rendered HTML contains exactly one id attribute per heading,
        that this id strictly matches the authored explicit ASCII anchor,
        and that no generator-derived slug IDs exist in the DOM.
        """
        errors: list[ValidationError] = []
        parser = RenderedHeadingParser()
        parser.feed(html_str)
        parser.close()
        raw_anchors = parser.scoped_unconsumed if parser.found_content else parser.unconsumed
        headings = parser.scoped_headings if parser.found_content else parser.headings
        for raw in raw_anchors:
            errors.append(ValidationError("ERR_UNCONSUMED_ANCHOR_TAG", file_path,
                f"Unconsumed anchor element found in rendered DOM: '{raw}'"))
        seen = set()
        for tag, attrs, content in headings:
            text = content.strip()
            ids = [value for key, value in attrs if key == 'id']
            if not ids or not ids[0]:
                errors.append(ValidationError("ERR_MISSING_HEADING_ID", file_path,
                    f"Rendered <{tag}> heading '{text}' missing required 'id' attribute"))
                continue
            if len(ids) > 1:
                errors.append(ValidationError("ERR_DUPLICATE_HEADING_ID", file_path,
                    f"Rendered <{tag}> heading '{text}' has multiple id attributes"))
            value = ids[0]
            if value in seen:
                errors.append(ValidationError("ERR_DUPLICATE_HEADING_ID", file_path,
                    f"Duplicate heading id '{value}' in rendered DOM"))
            seen.add(value)
            if expected_anchors is not None and value not in expected_anchors:
                slug = re.sub(r"[\s_-]+", "-", re.sub(r"[^\w\s-]", "", text.lower())).strip("-")
                if value == slug or value.startswith(f"{slug}-"):
                    errors.append(ValidationError("ERR_GENERATOR_SLUG_DETECTED", file_path,
                        f"Generator-derived slug '{value}' detected on <{tag}> '{text}' (expected explicit anchor from {expected_anchors})"))
                else:
                    errors.append(ValidationError("ERR_UNEXPECTED_HEADING_ID", file_path,
                        f"Unexpected heading id '{value}' on <{tag}> '{text}' (expected from {expected_anchors})"))
        if expected_anchors is not None:
            for anchor in expected_anchors:
                if anchor not in seen:
                    errors.append(ValidationError("ERR_MISSING_EXPECTED_HEADING", file_path,
                        f"Expected explicit heading anchor '{anchor}' is missing from rendered DOM"))
        return errors



def main() -> int:
    parser = argparse.ArgumentParser(description="ERPForAll documentation site schema and manifest checker")
    parser.add_argument("files", nargs="*", help="Markdown documentation files to validate")
    parser.add_argument("--manifest", help="Path to publication manifest JSON to validate")
    parser.add_argument("--allow-empty-sources", action="store_true", help="Permit manifest with empty sources list")
    parser.add_argument("--json", action="store_true", help="Output validation errors in structured JSON")
    parser.add_argument("--schema-dir", help="Directory holding the docs/schema/*.json files (default: docs/schema of this checkout)")
    parser.add_argument("--hash", help="Compute deterministic source_hash for the given English markdown file")
    parser.add_argument("--verify-rendered-html", help="Verify rendered HTML headings against ADR 0043 §6 contract")

    args = parser.parse_args()
    try:
        validator = DocSiteValidator(allow_empty_sources=args.allow_empty_sources, schema_dir=args.schema_dir)
    except SchemaLoadError as e:
        print(f"ERR_SCHEMA_LOAD: {e}", file=sys.stderr)
        return 2

    if args.hash:
        p = Path(args.hash)
        fm, body, errors = validator.validate_file(p)
        if errors:
            for err in errors:
                print(str(err), file=sys.stderr)
            return 1
        if fm is None or body is None:
            print("Failed to read front matter or body", file=sys.stderr)
            return 1
        h = validator.compute_source_hash(fm, body)
        print(h)
        return 0

    if args.verify_rendered_html:
        html_errors = validator.validate_rendered_paths(args.verify_rendered_html, args.manifest)
        if html_errors:
            for err in html_errors:
                print(str(err), file=sys.stderr)
            return 1
        print("verify-rendered-html: OK")
        return 0

    all_errors: list[ValidationError] = []

    if args.manifest:
        errs = validator.validate_manifest(args.manifest)
        all_errors.extend(errs)

    for f in args.files:
        _, _, errs = validator.validate_file(f)
        all_errors.extend(errs)

    if not args.manifest and not args.files:
        # Default: if docs/manifest.json exists, validate it
        default_manifest = Path("docs/manifest.json")
        if default_manifest.exists():
            errs = validator.validate_manifest(default_manifest)
            all_errors.extend(errs)
        else:
            print(f"Default manifest '{default_manifest}' does not exist", file=sys.stderr)
            return 1

    if args.json:
        print(json.dumps([e.to_dict() for e in all_errors], indent=2))
    else:
        for e in all_errors:
            print(str(e), file=sys.stderr)

    return 1 if all_errors else 0


if __name__ == "__main__":
    sys.exit(main())
