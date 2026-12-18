#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Check the public approval inventory against shipped addons and review entry points."""

from __future__ import annotations

import re
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
INVENTORY = ROOT / "docs/approval-inventory.md"
STATUSES = {"Shared", "Optional", "Linked", "Control", "None"}
RECEIPT_WRITE = re.compile(
    r"\b(?:insert\s+into|update|delete\s+from|truncate(?:\s+table)?)\s+"
    r"(?:public\.)?ir_approval_(?:request|decision)\b",
    re.IGNORECASE,
)
HOOK = re.compile(
    r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?fn\s+"
    r"(_approval_apply|action_approve(?:_\w+)?|button_approve|action_approval_history|"
    r"erp_release_document|erp_decide|_native_submit|_native_decide|_approval_allowed|"
    r"_route_confirmation|_confirmation_review_ready|_review_posting)\s*\(",
    re.MULTILINE,
)


def main() -> None:
    manifests = {path.parent.name: path for path in (ROOT / "addons").glob("*/manifest.toml")}
    actions: set[tuple[str, str]] = set()
    reviewed_files: Counter[Path] = Counter()
    errors: list[str] = []
    doc = INVENTORY.read_text(encoding="utf-8")
    for line, row in enumerate(doc.splitlines(), 1):
        if not row.startswith("|") or row.startswith(("| Addon |", "|---")):
            continue
        cells = [item.strip() for item in row.strip("|").split("|")]
        if len(cells) != 7 or not all(cells):
            errors.append(f"line {line}: fill all seven inventory columns")
            continue
        owner, action, _, _, status, issue, evidence = cells
        link = re.fullmatch(r"\[(\w+)\]\(\.\./(addons/(\w+)/[^)]+)\)", owner)
        if not link or link[1] != link[3] or link[1] not in manifests:
            errors.append(f"line {line}: link to a source file in the named addon")
            continue
        addon, path = link[1], ROOT / link[2]
        if not path.is_file() or not path.resolve().is_relative_to(manifests[addon].parent):
            errors.append(f"line {line}: invalid source path {link[2]}")
        if status not in STATUSES:
            errors.append(f"line {line}: unknown review status {status}")
        if (addon, action) in actions:
            errors.append(f"line {line}: repeated action {addon} / {action}")
        actions.add((addon, action))
        reference = re.fullmatch(r"\[#(\d+)\]\[\1\]", issue)
        if not reference or (
            f"[{reference[1]}]: https://github.com/IndoERP/ERPForAll/issues/{reference[1]}\n"
            not in doc
        ):
            errors.append(f"line {line}: link the tracking issue")
        if status in {"Shared", "Optional", "Linked", "Control"}:
            reviewed_files[path] += 1
        if status in {"Shared", "Optional"} or evidence != "Source":
            test = re.fullmatch(r"\[Test\]\(\.\./([^)]*/tests/[^)]+)\)", evidence)
            if not test or not (ROOT / test[1]).is_file():
                errors.append(f"line {line}: link an existing regression test for {addon}")

    missing = manifests.keys() - {addon for addon, _ in actions}
    if missing:
        errors.append("add a row for each missing addon: " + ", ".join(sorted(missing)))
    # Multiple models can implement the same hook in one file. Require a row for
    # each decision, without counting its form and inbox entry points twice.
    for manifest in manifests.values():
        for path in (manifest.parent / "src").rglob("*"):
            if path.suffix not in {".rs", ".sql"} or not path.is_file():
                continue
            source = path.read_text(encoding="utf-8")
            if manifest.parent.name not in {"base", "approvals"} and RECEIPT_WRITE.search(source):
                errors.append(f"use the shared approval service in {path.relative_to(ROOT)}")
            hooks = Counter(HOOK.findall(source))
            if max(hooks.values(), default=0) > reviewed_files[path]:
                errors.append(f"review and link approval actions in {path.relative_to(ROOT)}")
    if errors:
        raise SystemExit("docs/approval-inventory.md\n" + "\n".join(sorted(errors)))
    print(f"Approval inventory covers {len(manifests)} addons and {len(actions)} rows.")


if __name__ == "__main__":
    main()
