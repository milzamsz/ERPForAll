# View Editor

[ERPForAll](https://erfora.org/) · [Platform and views](../README.md#platform-and-views)

Customise existing ERPForAll forms, lists and wizards from the app drawer. A publication applies to
one installed view in one company. The source XML, business records and other companies stay intact.

## Enable the app

1. Use a binary that links `view_editor`. The all-addon browser build includes its client. For a
   selective build include `view_editor` after `web` alongside your other browser addons.
   See [source installation](../../docs/install.md#source-installation).
2. Install **View Editor** from Apps in the target database. It depends on `base` and `web`.
3. In **Settings → Users**, assign **View Editor** to trusted layout authors. System administrators
   already have access. Switch to the target company and reopen the web client.
4. Open **View Editor**, select **Forms**, **Lists** or **Wizards** and search by view name or model.
   A wizard is a form on a transient model. Pick the specific view you want to change. Multiple
   actions can share that view.

## Design a layout

- Select a component on the canvas or search **Structure** by label or technical field name.
  Drag its grip or use **Move earlier**, **Move later** or **Alt + ↑ / ↓**. Tabs move within
  their notebook. To transfer a field between sibling sections containing only fields, drop it
  on the destination or change **Section**. Leave at least one field in each section.
- In **Properties**, edit labels and choose a compatible widget. The available choices depend
  on the field type and installed options. For example, change a Boolean checkbox to a toggle.
- On forms and wizards, adjust the group column count and span, field help, placeholders and
  text rows where supported. A nested group's span uses the columns of its parent.
- On lists, drag a column edge or enter a width from 48 to 1,200 pixels. Set the column to always
  visible, optional and initially shown, or optional and initially hidden. Keep one visible column.
  Users' existing column preferences can override optional defaults.
- Use the monitor and phone controls to check the layout. **Preview** uses illustrative values.
  It never submits a wizard, runs a button or loads a customer's record. Check record-dependent
  visibility and custom controls on the actual view.
- Use **Undo**, **Redo** or their keyboard shortcuts. **Save draft** or **Ctrl/Cmd + S** saves a
  revision for the company's editors. It leaves the current publication active.

## Publish and recover

**Publish** confirms the target company and appends a revision. Reopen the affected screen.
Other sessions may need a reload to refresh cached view descriptions. A conflicting save is
rejected. Reopen the view and reapply your edits to the latest revision.

**Revision history** lists up to 50 recent revisions. Load an earlier compatible revision, review it,
then publish to make it current. **Restore original** immediately returns to the installed layout
after confirmation and keeps the revisions. The installed layout includes inherited changes from
other addons.

## Scope and safeguards

The catalogue covers active primary record views on readable models. Generated fallback views,
group-restricted primary definitions and service forms are outside the editor's scope. A change
applies only when the installed view matches the authorized layout used to design it. If an addon
upgrade, translation or permissions produce a different layout, the web client receives the
installed version and the server logs a warning. Reopen the editor to review the current source.

The server accepts only presentation changes on existing components. It checks widget compatibility,
preserves field membership, and rejects unknown edits, stale layouts and cross-company saves.
Actions, expressions, permissions, required flags, field bindings and dialog buttons remain under
the installed addon's control. Each patch accepts at most 512 changed nodes and 64 KiB of JSON.
Keep confidential values out of shared labels and hints.

For printed documents and receipts use [Report Designer](../report_designer/README.md).
