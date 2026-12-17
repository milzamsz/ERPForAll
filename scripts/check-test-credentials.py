#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Catch new literal Rust test passwords before CodeQL. Never print the matched text."""

import argparse
import re
import subprocess


# These helpers take (harness, login, password, ...), often across several lines.
FIXTURE = re.compile(
    r'\b(?:(?:let|const|static)\s+(?:mut\s+)?(?:\w+_)?(?:password|passphrase|phrase)'
    r'\s*(?::[^=;\n]*)?=\s*'
    r'|user_(?:with_password|in_groups)\s*\([^,;]+,[^,;]+,\s*)'
    r'&?(?:b?r#*|b)?"(?P<value>[^"\n]+)"',
    re.IGNORECASE,
)


def violations(source: str, patch: str):
    """Check the literal's line, allowing untouched fixtures in an edited file."""
    additions = set()
    for match in re.finditer(r'^@@ -[\d,]+ \+(\d+)(?:,(\d+))? @@', patch, re.MULTILINE):
        start, size = int(match[1]), int(match[2] or 1)
        additions.update(range(start, start + size))
    line, offset = 1, 0
    for match in FIXTURE.finditer(source):
        line += source.count('\n', offset, match.start('value'))
        offset = match.start('value')
        if line in additions:
            yield line


def git(*args):
    return subprocess.check_output(['git', *args], text=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--base', required=True)
    base = parser.parse_args().base
    diff = ['--no-renames', '--no-ext-diff', '--no-color', base, 'HEAD', '--']
    paths = git('diff', '--name-only', '-z', '--diff-filter=AM', *diff, ':(glob)**/tests/**/*.rs')
    failed = False
    for path in filter(None, paths.split('\0')):
        source = git('show', 'HEAD:' + path)
        patch = git('diff', '-U0', *diff, ':(literal)' + path)
        for line in violations(source, patch):
            print(f'{path!r}:{line}: generate a test credential with erp_testkit::fixtures::password()')
            failed = True
    return int(failed)


if __name__ == '__main__':
    raise SystemExit(main())
