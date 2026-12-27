/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { expect, test } from "vitest";
import type { WidgetEnvironment } from "@erpforall/client";
import { FormUse } from "../../../web/static/src/client/form-changes.js";
import { resolveFieldWidget } from "../../../web/static/src/client/registry.js";
import "../src/client.js";

test.each([["hr.resume_timeline", "+ Add Entry"], ["hr.skills_panel", "+ Add Skill"]])("%s keeps the form from being drawn again while its add window is open", async (widget, add) => {
  const jobs: Promise<void>[] = [];
  const handle = resolveFieldWidget(widget, "form").render({ field: { name: "lines", readonly: false }, context: {}, values: { id: 1 },
    rpc: { call: async () => ({ records: [] }) }, run: (job: () => Promise<void>) => jobs.push(job()) } as unknown as WidgetEnvironment);
  document.body.append(handle.node);
  const use = new FormUse(() => [handle.node]);
  const press = (label: string) => [...document.querySelectorAll("button")].find(button => button.textContent === label)!.click();
  expect(use.occupied()).toBe(false);
  press(add);
  await Promise.all(jobs);
  expect(use.occupied()).toBe(true);
  press("Cancel");
  expect(use.occupied()).toBe(false);
  use.dispose(); handle.dispose(); handle.node.remove();
});
