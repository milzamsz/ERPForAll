/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { expect, test } from "vitest";
import implementationXml from "../../views/implementation.xml?raw";

test("projects and steps can load both read-only import receipt subviews", () => {
  const xml = new DOMParser().parseFromString(implementationXml, "application/xml");
  expect(xml.querySelector("parsererror")).toBeNull();
  expect(xml.querySelector('#implementation_project_form form field[name="step_ids"]')).toBeTruthy();
  const receipts = xml.querySelector('#implementation_step_form form field[name="import_ids"]');
  expect(receipts?.getAttribute("readonly")).toBe("1");
  expect(receipts?.childElementCount).toBe(0);

  // The client requests both views together, even when the relation is read-only.
  for (const kind of ["list", "form"]) {
    const view = xml.getElementById(`implementation_import_${kind}`);
    expect(view?.querySelector('field[name="model"]')?.textContent).toBe("ai.implementation.import");
    const root = view?.querySelector(`field[name="arch"] > ${kind}`);
    for (const action of ["create", "edit", "delete"]) {
      expect(root?.getAttribute(action)).toBe("0");
    }
    expect(Array.from(root!.querySelectorAll("field"), field => field.getAttribute("name")).sort())
      .toEqual(["create_date", "create_uid", "model_name", "record_count"]);
  }
});
