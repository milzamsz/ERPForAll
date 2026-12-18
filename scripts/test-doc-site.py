#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Regression checks for importing the repository's public Markdown into Starlight."""
import importlib.util
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("site_build", Path(__file__).with_name("doc_site_assemble.py"))
build = importlib.util.module_from_spec(spec)
spec.loader.exec_module(build)


class GuideTests(unittest.TestCase):
    def test_comments_preserve_prose_and_line_numbers(self):
        lint = build.ADAPTER.DocSiteValidator().extract_and_validate_anchors
        body = '<!-- note\n## Example\n<div>\n    -->\n<a id="intro"></a>\n## Intro\n<!-- one --><!-- two --><br>'
        anchors, errors = lint(body, "guide.md")
        self.assertEqual(anchors, ["intro"])
        self.assertEqual([(e.code, e.line) for e in errors], [("ERR_FORBIDDEN_RAW_HTML", 7)])

    def test_comment_markers_in_code_cannot_hide_html(self):
        lint = build.ADAPTER.DocSiteValidator().extract_and_validate_anchors
        for example in ("`<!--`", "```md\n<!--\n```", "    <!--"):
            with self.subTest(example=example):
                _, errors = lint(example + "\n<br>\n-->", "guide.md")
                self.assertEqual([e.code for e in errors], ["ERR_FORBIDDEN_RAW_HTML"])

    def test_unclosed_comment_does_not_swallow_later_html(self):
        lint = build.ADAPTER.DocSiteValidator().extract_and_validate_anchors
        _, errors = lint("Intro\n<!-- note\n<br>", "guide.md")
        self.assertEqual([e.line for e in errors], [2, 3])

    def test_publication_scope(self):
        public = ["README.md", "docs/install.md", "addons/README.md", "addons/hr_leave/README.md"]
        private = ["AGENTS.md", "docs/design/README.md", "docs/status.md", "vendor/a/README.md",
                   "docs/user/first.md", "crates/test/tests/fixtures/README.md"]
        routes = build.guide_routes(map(Path, public + private))
        self.assertEqual(list(routes.values()), [
            "guides/overview", "guides/install", "guides/catalog", "guides/addons/hr-leave"
        ])

    def test_duplicate_route(self):
        with self.assertRaisesRegex(ValueError, "Duplicate"):
            build.guide_routes(map(Path, ["docs/catalog.md", "addons/README.md"]))

    def test_linked_image_and_code_sample(self):
        source = '[![Wizard](setup.png)](guide.md#setup)\n```sh\n[ignored](fake.md)\n```'
        links = build.ADAPTER.extract_markdown_links(source)
        self.assertEqual([link.target for link in links], ["setup.png", "guide.md#setup"])

    def test_current_guides_and_images(self):
        files = b'README.md\0docs/install.md\0docs/README.md\0addons/README.md\0'
        with tempfile.TemporaryDirectory() as folder:
            with patch.object(build.subprocess, "check_output", return_value=files):
                with self.assertRaisesRegex(ValueError, "unresolved link"):
                    build.export_guides(Path(folder), "next", {}, {"groups": []})


if __name__ == "__main__":
    unittest.main()
