## What and why

<!-- Link the issue or originating discussion and identify the acceptance checks this change satisfies. -->

## Checklist

- [ ] Tests cover the new or changed behaviour.
- [ ] New addons and protected actions follow the [shared review contract](../docs/approval-integrations.md) and appear in the [approval inventory](../docs/approval-inventory.md).
- [ ] Unsupported cases fail loudly: a clear error, no silent default.
- [ ] Docs are updated when behaviour, commands or configuration change (`docs/`).
- [ ] `scripts/check.sh --affected --tests` passes (and the web checks for web changes).
- [ ] No code copied from other projects without a compatible licence; no secrets.
- [ ] Every commit is signed off (`git commit -s`, DCO) by the person submitting.
