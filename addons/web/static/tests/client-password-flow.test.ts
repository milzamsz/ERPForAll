/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { expect, test, vi } from "vitest";
import { generatePassword, passwordFormValues, passwordList, passwordResetRows } from "../src/client/password-editor.js";
import { passwordArguments, passwordResubmitted, passwordSubmission, type Resubmission } from "../src/client/password-flow.js";
import { runObjectButton, type ButtonEnvironment } from "../src/client/buttons.js";
import type { ButtonNode } from "../src/client/metadata.js";
import { RecordState } from "../src/client/record.js";
import { ClientError, type RpcClient } from "../src/client/transport.js";

const context = { lang: "en_US" };

/// (partial: browser half; the closed set of submissions the client sends as managed operations)
test("only the three password submissions skip the save, and only fixed operations are resubmitted", () => {
  expect(passwordSubmission("res.users.identitycheck", "run_check")).toBe("confirm_identity");
  expect(passwordSubmission("change.password.own", "change_password")).toBe("change_own");
  expect(passwordSubmission("change.password.wizard", "change_password_button")).toBe("reset_users");
  expect(passwordSubmission("res.users", "action_change_password_wizard")).toBeUndefined();
  expect(passwordSubmission("test.book", "run_check")).toBeUndefined();
  expect(passwordResubmitted("res.users", "action_change_password_wizard")).toBe(true);
  expect(passwordResubmitted("res.users", "preference_change_password")).toBe(true);
  expect(passwordResubmitted("res.users.identitycheck", "run_check")).toBe(false);
  expect(passwordResubmitted("res.users", "preference_save")).toBe(false);
});

/// (partial: browser half; the identity check names no record and carries only the typed password)
test("the identity confirmation sends the typed password without record ids", () => {
  expect(passwordArguments("confirm_identity", { password: "typed-secret" }, undefined, context))
    .toEqual({ password: "typed-secret", context });
  expect(passwordArguments("confirm_identity", { password: false }, undefined, context)).toEqual({ password: "", context });
});

/// (partial: browser half; the own form's new password and confirmation are sent as parameters)
test("the own password form sends its wizard id with both typed values", () => {
  expect(passwordArguments("change_own", { new_password: "a", confirm_password: "b" }, 9, context))
    .toEqual({ ids: [9], new_password: "a", confirm_password: "b", context });
  expect(() => passwordArguments("change_own", { new_password: "a" }, undefined, context)).toThrow(/opened by the server/);
});

/// (partial: browser half; one change per server-created line, untouched lines empty so the server skips them)
test("the reset wizard sends one change per selected-user line", () => {
  const values = { user_ids: [{ id: 31, user_login: "target", new_passwd: "next" }, { id: 32, user_login: "other", new_passwd: false }, 33] };
  expect(passwordArguments("reset_users", values, 7, context)).toEqual({ ids: [7], context, changes: [
    { line_id: 31, new_passwd: "next" }, { line_id: 32, new_passwd: "" }, { line_id: 33, new_passwd: "" }
  ] });
  expect(() => passwordArguments("reset_users", { user_ids: [{ user_login: "added", new_passwd: "x" }] }, 7, context)).toThrow(/added by the server/);
  expect(() => passwordArguments("reset_users", { user_ids: [{ id: 31, new_passwd: 5 }] }, 7, context)).toThrow(ClientError);
  expect(() => passwordArguments("reset_users", {}, 7, context)).toThrow(/no selected users/);
});

const node = (name: string): ButtonNode => ({ kind: "button", name, label: name, variant: "primary", confirm: null, invisible: null });
const environment = (model: string, extra: Partial<ButtonEnvironment> = {}) => {
  const log: unknown[] = [];
  const env: ButtonEnvironment = {
    model, context, id: () => 9, dirty: () => true,
    save: vi.fn(async () => { log.push("save"); }),
    call: vi.fn(async (m: string, method: string, args: Record<string, unknown>) => { log.push([m, method, args]); return { type: "ir.actions.act_window_close" }; }),
    reload: vi.fn(async () => {}),
    confirm: async () => true,
    ...extra
  };
  return { env, log };
};

/// (partial: browser half; a dirty password form is never saved, its secrets go only to the operation)
test("a password submission skips the save even when the form is dirty", async () => {
  const results: unknown[] = [];
  const { env, log } = environment("change.password.own", {
    secretArguments: async (method, effective) => method === "change_password" ? { ids: [9], new_password: "a", confirm_password: "a", context: effective() } : undefined,
    result: async (value, effective, resubmit) => { results.push([value, effective, resubmit?.method]); }
  });
  await runObjectButton(node("change_password"), env);
  expect(log).toEqual([["change.password.own", "change_password", { ids: [9], new_password: "a", confirm_password: "a", context }]]);
  expect(env.save).not.toHaveBeenCalled();
  expect(results).toEqual([[{ type: "ir.actions.act_window_close" }, undefined, "change_password"]]);
});

/// (partial: browser half; a refused form validation sends nothing)
test("a password submission that its form refuses sends nothing", async () => {
  const { env, log } = environment("change.password.own", { secretArguments: async () => null, result: vi.fn(async () => {}) });
  await runObjectButton(node("change_password"), env);
  expect(log).toEqual([]);
  expect(env.result).not.toHaveBeenCalled();
});

/// (partial: browser half; the kept operation is sent again unchanged, through the resubmission call)
test("a resubmittable operation hands its result a kept copy that repeats the exact call", async () => {
  let kept: Resubmission | undefined;
  const again = vi.fn(async () => "again");
  const { env, log } = environment("res.users", { dirty: () => false, resubmitCall: again,
    secretArguments: async () => undefined, result: async (_value, _effective, resubmit) => { kept = resubmit; } });
  await runObjectButton(node("action_change_password_wizard"), env);
  expect(log).toEqual([["res.users", "action_change_password_wizard", { ids: [9], context }]]);
  expect(kept?.model).toBe("res.users");
  expect(await kept!.call()).toBe("again");
  expect(again).toHaveBeenCalledWith("res.users", "action_change_password_wizard", { ids: [9], context });
  // ordinary buttons keep their two-argument result call
  const plain = vi.fn(async () => {});
  await runObjectButton(node("lend"), environment("test.book", { dirty: () => false, result: plain }).env);
  expect(plain).toHaveBeenCalledWith({ type: "ir.actions.act_window_close" });
});

/// (partial: browser half; the record state refuses to save any of the four password models)
test("a password model's record state refuses a generic save before any request", async () => {
  const rpc = { call: vi.fn() } as unknown as RpcClient;
  for (const model of ["res.users.identitycheck", "change.password.own", "change.password.wizard", "change.password.user"]) {
    await expect(new RecordState(rpc, model, [], {}).save()).rejects.toThrow(/never saved/);
  }
  expect(rpc.call).not.toHaveBeenCalled();
});

test("reset inputs retain the selected server line ids when only one account receives a password", () => {
  const rows = [{ id: 31, user_login: "first" }, { id: 32, user_login: "second" }];
  const field = { kind: "char", required: false, readonly: false, selection: null, relation: null, relationField: null } as const;
  const form = document.createElement("form");
  const editor = passwordResetRows(rows, [
    { ...field, name: "user_login", label: "Login", readonly: true },
    { ...field, name: "new_passwd", label: "New password" },
  ]);
  form.append(editor.node);
  expect([...form.querySelectorAll("legend")].map(label => label.textContent)).toEqual(["first", "second"]);
  const inputs = [...form.querySelectorAll("input")];
  expect(inputs.every(input => input.type === "password" && !input.required)).toBe(true);
  inputs[1]!.value = "replacement";
  const values = passwordFormValues("reset_users", form, { user_ids: rows });
  expect(passwordArguments("reset_users", values, 7, context)["changes"]).toEqual([
    { line_id: 31, new_passwd: "" }, { line_id: 32, new_passwd: "replacement" }
  ]);
  editor.dispose();
  expect(inputs.every(input => input.value === "")).toBe(true);
});

const resetRows = (rows: Record<string, unknown>[]) => {
  const field = { kind: "char", required: false, readonly: false, selection: null, relation: null, relationField: null } as const;
  const editor = passwordResetRows(rows, [
    { ...field, name: "user_login", label: "Login", readonly: true },
    { ...field, name: "new_passwd", label: "New password" },
  ]);
  const form = document.createElement("form");
  form.append(editor.node);
  document.body.replaceChildren(form);
  const press = (label: string) => [...form.querySelectorAll("button")].find(button => button.textContent === label)!;
  return { editor, form, press, inputs: [...form.querySelectorAll("input")] };
};
const READABLE = /^(?:[a-hjkmnp-z2-9]{4}-){4}[a-hjkmnp-z2-9]{4}$/;

test("a generated password has 20 readable random characters and never uses Math.random", () => {
  const weak = vi.spyOn(Math, "random");
  const passwords = Array.from({ length: 500 }, generatePassword);
  expect(passwords.every(password => READABLE.test(password))).toBe(true);
  expect(new Set(passwords).size).toBe(500);
  expect(new Set(passwords.join("").replaceAll("-", "")).size).toBe(31);
  expect(weak).not.toHaveBeenCalled();
});

test("a random byte that would favour some characters is drawn again", () => {
  const bytes = [255, 248, ...Array.from({ length: 20 }, () => 247)];
  const random = vi.spyOn(crypto, "getRandomValues").mockImplementation(target => { (target as Uint8Array)[0] = bytes.shift()!; return target; });
  try { expect(generatePassword()).toBe("9999-9999-9999-9999-9999"); } finally { random.mockRestore(); }
  expect(bytes).toEqual([]);
});

test("the password list quotes its cells and keeps a login from running as a formula", () => {
  expect(passwordList([["budi@example.com", "abcd-efgh"], ['a,"b"', "x;y"], ["=1+1", "=typed"], ["+62811", "p"], ["-x", "p"], ["@x", "p"], [" =1", "p"]])).toBe([
    "username,password", "budi@example.com,abcd-efgh", '"a,""b""","x;y"', "'=1+1,=typed", "'+62811,p", "'-x,p", "'@x,p", "' =1,p", ""
  ].join("\n"));
});

test("Generate passwords fills every row only when pressed, and one row can be edited after it", async () => {
  const rows = [{ id: 31, user_login: "first" }, { id: 32, user_login: "second" }];
  const { editor, form, press, inputs } = resetRows(rows);
  expect([press("Copy list").disabled, press("Download list").disabled]).toEqual([true, true]);
  inputs[0]!.value = "typed"; inputs[0]!.dispatchEvent(new Event("input", { bubbles: true }));
  expect([press("Copy list").disabled, inputs[0]!.value, inputs[0]!.type]).toEqual([false, "typed", "password"]);
  const notice = [...form.querySelectorAll("p")].find(line => line.textContent!.includes("only here and only now"))!;
  expect(notice.hidden).toBe(true);

  press("Generate passwords").click();
  expect(inputs.every(input => READABLE.test(input.value) && input.type === "text" && !input.spellcheck)).toBe(true);
  expect(inputs[0]!.value).not.toBe(inputs[1]!.value);
  expect(notice.hidden).toBe(false);
  expect(form.textContent).toContain("change the password after the first sign-in");

  // The server trims a password, so the list does too; a cleared row stays unchanged and is not listed.
  inputs[1]!.value = " edited ";
  const written: string[] = [];
  vi.stubGlobal("navigator", { clipboard: { writeText: async (text: string) => { written.push(text); } } });
  press("Copy list").click();
  await vi.waitFor(() => expect(form.textContent).toContain("List copied."));
  expect(written).toEqual([`username,password\nfirst,${inputs[0]!.value}\nsecond,edited\n`]);
  inputs[1]!.value = "";
  press("Copy list").click();
  await vi.waitFor(() => expect(written[1]).toBe(`username,password\nfirst,${inputs[0]!.value}\n`));
  vi.stubGlobal("navigator", {});
  press("Copy list").click();
  await vi.waitFor(() => expect(form.textContent).toContain("Download the list instead"));
  vi.unstubAllGlobals();
  editor.dispose();
  expect(inputs.every(input => input.value === "")).toBe(true);
});

test("Download list saves the same list as a CSV file", async () => {
  const { press, inputs } = resetRows([{ id: 31, user_login: "first" }]);
  inputs[0]!.setAttribute("aria-invalid", "true");
  press("Generate passwords").click();
  expect(inputs[0]!.hasAttribute("aria-invalid")).toBe(false);
  const saved: Blob[] = [], names: string[] = [];
  const create = URL.createObjectURL, revoke = URL.revokeObjectURL;
  URL.createObjectURL = blob => { saved.push(blob as Blob); return "blob:list"; }; URL.revokeObjectURL = () => {};
  const click = vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(function (this: HTMLAnchorElement) { names.push(this.download); });
  try { press("Download list").click(); } finally { URL.createObjectURL = create; URL.revokeObjectURL = revoke; click.mockRestore(); }
  expect(names).toEqual(["passwords.csv"]);
  expect(saved[0]!.type).toBe("text/csv;charset=utf-8");
  const text = await new Promise(resolve => { const reader = new FileReader(); reader.onload = () => resolve(reader.result); reader.readAsText(saved[0]!); });
  expect(text).toBe(`username,password\nfirst,${inputs[0]!.value}\n`);
});
