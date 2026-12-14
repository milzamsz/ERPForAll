/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { afterEach, expect, test, vi } from "vitest";
import { bindScreenActions, screenActions } from "../src/client/screen-actions.js";

afterEach(() => document.body.replaceChildren());

test("only a unique, live, registered component can act", () => {
  const button = document.createElement("button");
  button.setAttribute("data-screen-controls", "");
  document.body.append(button);
  let active = true;
  const offered = () => screenActions(document.body, () => active);
  expect(offered()).toEqual([]);
  const run = vi.fn();
  const register = (node: HTMLElement) => bindScreenActions(node, [{ id: "view_graph", label: "Chart", run }]);
  register(button);
  const choice = offered()[0]!;
  expect(choice.invoke()).toBe(true);
  active = false;
  expect(choice.invoke()).toBe(false);
  active = true;
  button.disabled = true;
  expect(choice.invoke()).toBe(false);
  button.disabled = false;
  register(button);
  expect(choice.invoke()).toBe(false);
  const second = document.createElement("button");
  document.body.append(second);
  register(second);
  expect(offered()).toEqual([]);
  second.remove();
  const current = offered()[0]!;
  button.remove();
  expect(current.invoke()).toBe(false);
  expect(run).toHaveBeenCalledOnce();
});
