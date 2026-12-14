---
schema: 1
id: developer/addon-guide/bootstrap-identities
title: "Native base bootstrap identities"
description: "base supplies res.partner with name, email, active and optional company, and the nullable res.users.partner_id relation. New administrator activation must create a real contact and link it in the same ORM transaction; base seed files contain no credentials or active default administrator."
audience: developer
kind: reference
module: core
version: next
lang: en
models: []
rpc: []
spec_ids: []
---
# Native base bootstrap identities

`base` supplies `res.partner` with name, email, active and optional company, and the
nullable `res.users.partner_id` relation. New administrator activation must create a real
contact and link it in the same ORM transaction; base seed files contain no credentials
or active default administrator. The nullable field preserves old user rows. User/contact
field delegation is not implemented by this minimum foundation.

The real base manifest loads groups before capabilities and loads the main company after
currencies. Native policy identifiers are `base.group_user`, `base.group_user_regular`,
`base.group_portal`, `base.group_public`, `base.group_erp_manager`,
`base.default_user_group` and `base.group_system`. The initial company is
`base.main_company`, referencing `base.USD`. Group/company seed records are noupdate for
normal upgrades; explicit reinitialization retains the existing module lifecycle contract.

No public/portal permission is supplied. Configuration administration is limited to the
listed base models in `addons/base/security/ir.access.csv`; internal access is read-only
for selected metadata and allowed companies. An addon grants its own model rights through
its security data, never through an unconditional ORM bypass. Raw parameter/session/audit
write access is not granted by these seeds. Effective authenticated access is an integration
acceptance requirement, not implied by loading the seed rows successfully.
