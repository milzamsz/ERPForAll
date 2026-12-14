---
schema: 1
id: developer/addon-guide/calendar-view
title: "Calendar view"
description: "Declare a calendar (start, stop, colour, scales, popover and filter fields) for a model in a view file; what it supports, what it refuses, its bound and its address."
audience: developer
kind: reference
module: web
version: next
lang: en
models: []
rpc: []
spec_ids: ["SPEC-VIEW-111", "SPEC-VIEW-113", "SPEC-VIEW-114", "SPEC-VIEW-115", "SPEC-VIEW-125", "SPEC-VIEW-240", "SPEC-VIEW-241", "SPEC-VIEW-242", "SPEC-VIEW-243", "SPEC-VIEW-244"]
---
# Calendar view

A calendar view places a model's records on a day, week, month or year grid by a start and an optional stop field. An
addon declares it in a view file and adds `calendar` to the action's `view_mode`; no code is needed.

```xml
<record id="loan_calendar" model="ir.ui.view">
    <field name="name">sample_library.loan.calendar</field>
    <field name="model">sample_library.loan</field>
    <field name="arch" type="xml">
        <calendar string="Loans" date_start="loan_date" date_stop="due_date" color="borrower_id" mode="month">
            <field name="book_id"/>
            <field name="borrower_id" filters="1"/>
            <field name="state" filters="1"/>
            <field name="return_date"/>
        </calendar>
    </field>
</record>
<record id="loan_action" model="ir.actions.act_window">
    <field name="res_model">sample_library.loan</field>
    <field name="view_mode">list,form,calendar</field>
</record>
```

<a id="root-attributes"></a>
## Root attributes

| Attribute | Meaning | Default |
|---|---|---|
| `date_start` | Required. A stored `date` or `datetime` field: where an event starts | none (refused when absent) |
| `date_stop` | A field of the same type: where it stops | the event stops where it starts |
| `all_day` | A boolean field: the event covers whole days | events of a `date` field are always all-day |
| `color` | A many2one or integer field: events with the same value share a palette colour (11 colours, cycled) | no colour |
| `mode` | The scale shown first: `day`, `week`, `month` or `year` | `week` when offered, else the first scale |
| `scales` | The scales offered, comma separated, in toolbar order | all four |
| `create`, `edit`, `delete`, `quick_create`, `month_overflow` | Static booleans (`0`/`1`, `True`/`False`) | on |
| `hide_date`, `hide_time` | Leave the date or the time out of an event's "When" line | off |
| `event_limit` | Events shown in one month cell before "+n more" (1 to 50) | 5 |

`edit="0"` labels the popover button Open instead of Edit; `delete="0"` removes Delete. `create` and `quick_create`
are carried in the description for later; creating, moving and resizing events from the calendar is not available yet.

<a id="field-children"></a>
## Field children

Each `<field name="..."/>` is shown in the event popover, labelled with `string` or the field's label;
`invisible="1"` leaves it out. `filters="1"` on a many2one or selection field adds a side-panel section with one
checkbox per value found in the visible range; its values are filtered in memory, without a read. When the filter
field is also the colour field, each value shows its colour.

<a id="what-is-refused-by-name"></a>
## What is refused, by name

Everything the first calendar slices do not carry is refused when the view loads, never ignored
(SPEC-VIEW-241): a missing or wrongly typed date field, an unknown or repeated scale, a `mode` outside `scales`, an
`event_limit` outside 1 to 50, an expression in a flag, other child elements, a field named twice. These reference
attributes are refused with a message saying they are not available yet: `aggregate`, `event_open_popup`, `form_view_id`,
`create_name_field`, `quick_create_view_id`, `multi_create_view`, `show_unusual_days`, `show_date_picker`, `schedule`,
`js_class`, `<popover>`, and on fields `widget`, `options`, `color`, `avatar_field`, `write_model`, `write_field`,
`filter_field`, and `filters` on other field kinds. Odoo 20 has no `date_delay`; it is an unknown attribute here too.

<a id="access"></a>
## Access

The calendar's root fields are needed to place an event: a user who cannot read one of them gets an access error for
the whole calendar. A `<field>` child the user cannot read is left out of the popover and the side panel
(SPEC-VIEW-243).

<a id="reading-the-range"></a>
## Reading the range

The client reads the records of the visible range with `web_search_read`: the search domain, then a range domain
"starts on or before the last moment of the range, and stops on or after its first moment (or has no stop and starts in
the range)". Datetime bounds are computed in the user's time zone and sent in UTC; date bounds are plain days. Weeks
start on Monday. The read asks for one record more than the setting `web.calendar_max_events` (Settings, database-wide;
default 1,000, floor 50, hard bound 20,000); when that record comes back the range is refused with a message naming the
setting, and nothing is drawn (SPEC-VIEW-242).

<a id="address"></a>
## Address

The page address keeps `calendar_scale` (`day`, `week`, `month`, `year`) and `calendar_date` (`YYYY-MM-DD`). Both are
checked by the server's address policy and by the client; a malformed value, or a scale the calendar does not offer, is
refused by name (SPEC-VIEW-244).

Behaviour matrix: `docs/design/m4-calendar-matrix.md`. User guide: `docs/user/calendar-view.md`.
