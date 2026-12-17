#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
from pathlib import Path
import runpy
import unittest

violations = runpy.run_path(str(Path(__file__).with_name("check-test-credentials.py")))["violations"]


class CredentialTests(unittest.TestCase):
    def test_fixed_bindings_and_fixture_calls(self):
        source = '''const PASSWORD: &str = "example";
let reviewer_password = r#"example"#;
user_with_password(&h, login, "example").await;
user_in_groups(
    &h, login,
    "example", &[group],
).await;'''
        self.assertEqual(list(violations(source, "@@ -0,0 +1,7 @@")), [1, 2, 3, 6])
        self.assertEqual(list(violations(source, "@@ -6 +6 @@")), [6])

    def test_unchanged_and_generated_credentials(self):
        source = '''let password = "example";
let admin_password = password();
user_with_password(&h, "example", &admin_password).await;
user_in_groups(&h, login, &password(), &[group]).await;'''
        self.assertEqual(list(violations(source, "@@ -2,0 +2,3 @@")), [])


if __name__ == '__main__':
    unittest.main()
