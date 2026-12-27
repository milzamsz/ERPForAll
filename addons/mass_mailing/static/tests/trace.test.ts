/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { expect, test } from "vitest";
import mailingXml from "../../views/mailing.xml?raw";

test("campaigns can open recipient details with both read-only trace views", () => {
  const xml = new DOMParser().parseFromString(mailingXml, "application/xml");
  expect(xml.querySelector("parsererror")).toBeNull();
  const recipients = xml.querySelector('#campaign_form form field[name="trace_ids"]');
  expect(recipients?.getAttribute("readonly")).toBe("1");

  // The client requests both views even when the Recipients tab is hidden on a draft.
  const traces = [...xml.querySelectorAll('record[model="ir.ui.view"]')]
    .filter(view => view.querySelector('field[name="model"]')?.textContent === "mailing.trace");
  for (const kind of ["list", "form"]) {
    const root = traces.flatMap(view => [...view.querySelectorAll(`field[name="arch"] > ${kind}`)]);
    expect(root).toHaveLength(1);
    for (const action of ["create", "edit", "delete"]) {
      expect(root[0]?.getAttribute(action)).toBe("0");
    }
    expect(Array.from(root[0]!.querySelectorAll("field"), field => field.getAttribute("name")).sort())
      .toEqual(["click_count", "clicked_at", "contact_id", "delivery_error", "delivery_state", "mailing_id", "open_count", "opened_at", "sent_at", "unsubscribed_at"]);
  }
});
