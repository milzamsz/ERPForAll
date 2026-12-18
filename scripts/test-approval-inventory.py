#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Regression cases for approval review coverage in a miniature addon tree."""
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path


class ApprovalInventory(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        root = Path(temp.name)
        self.checker = root / "scripts/check-approval-inventory.py"
        self.checker.parent.mkdir()
        self.checker.write_bytes(Path(__file__).with_name(self.checker.name).read_bytes())
        self.source = root / "addons/sample/src/lib.rs"
        self.source.parent.mkdir(parents=True)
        self.source.parent.parent.joinpath("manifest.toml").touch()
        self.source.touch()
        self.inventory = root / "docs/approval-inventory.md"
        self.inventory.parent.mkdir()
        self.inventory.write_text(
            "[296]: https://github.com/IndoERP/ERPForAll/issues/296\n"
            "| [sample](../addons/sample/src/lib.rs) | Edit | ACL | No review | None | [#296][296] | Source |\n",
            encoding="utf-8",
        )

    def check(self):
        return subprocess.run(
            [sys.executable, "-I", str(self.checker)], capture_output=True, text=True, check=False
        )

    def test_new_addon_needs_a_row(self):
        self.assertEqual(self.check().returncode, 0)
        self.inventory.write_text("", encoding="utf-8")
        self.assertIn("missing addon: sample", self.check().stderr)

    def test_new_review_needs_source_and_evidence(self):
        self.source.write_text("async fn action_approve() {}", encoding="utf-8")
        self.assertIn("review and link approval actions", self.check().stderr)

    def test_business_addon_cannot_write_its_own_signatures(self):
        self.source.with_suffix(".sql").write_text(
            "INSERT INTO ir_approval_decision DEFAULT VALUES", encoding="utf-8"
        )
        self.assertIn("use the shared approval service", self.check().stderr)


if __name__ == "__main__":
    unittest.main()
