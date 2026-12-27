/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { button, el } from "./dom.js";
import { fieldShell } from "./field-shell.js";
import { saveFile } from "./file-save.js";
import type { Field } from "./metadata.js";
import { t } from "./translate.js";
import { ClientError } from "./transport.js";
import type { PasswordSubmission } from "./password-flow.js";

/** Without the look-alikes 0 o 1 l i, and in one letter case, so a password can be read aloud. */
const PASSWORD_CHARACTERS = "abcdefghjkmnpqrstuvwxyz23456789";

/** Twenty random characters (99 bits) in groups of four; two equal ones are not to be expected. */
export function generatePassword(): string {
  const count = PASSWORD_CHARACTERS.length, even = 256 - 256 % count;
  let text = "";
  while (text.length < 20) {
    const byte = crypto.getRandomValues(new Uint8Array(1))[0]!;
    // The bytes past the last full run would favour the first characters.
    if (byte < even) text += PASSWORD_CHARACTERS[byte % count];
  }
  return text.match(/.{4}/g)!.join("-");
}

/** The logins and passwords as CSV, one line per user, with the column names password managers know. */
export function passwordList(rows: readonly (readonly [login: string, password: string])[]): string {
  const cell = (text: string): string => /[",;\t\r\n]/.test(text) ? `"${text.replaceAll('"', '""')}"` : text;
  // Another person may have chosen the login: the apostrophe keeps a spreadsheet from running it as a formula.
  const lines = rows.map(([login, password]) => `${cell(/^\s*[=+\-@]/.test(login) ? `'${login}` : login)},${cell(password)}\n`);
  return `username,password\n${lines.join("")}`;
}

/** Keep the label associated with the input and the reveal button inside its right edge. Returns what shows or hides the text. */
export function wrapPassword(input: HTMLInputElement, label: string): (visible: boolean) => void {
  const frame = el("div", undefined, "managed-password-control");
  const show = (visible: boolean): void => {
    input.type = visible ? "text" : "password";
    reveal.setAttribute("aria-pressed", String(visible));
  };
  const reveal = button("", () => show(input.type === "password"), "managed-password-reveal");
  // A browser may send visible text to an online spelling service.
  input.spellcheck = false;
  reveal.setAttribute("aria-label", t("Show {label}", { label }));
  reveal.setAttribute("aria-controls", input.id);
  reveal.setAttribute("aria-pressed", "false");
  const eye = el("span", undefined, "password-eye");
  eye.setAttribute("aria-hidden", "true");
  reveal.append(eye);
  input.replaceWith(frame);
  frame.append(input, reveal);
  return show;
}

/** Server-created reset lines have fixed targets. Only the new password is editable. */
export function passwordResetRows(lines: readonly Record<string, unknown>[], fields: readonly Field[]) {
  const password = fields.find(field => field.name === "new_passwd" && !field.readonly);
  const loginField = fields.find(field => field.name === "user_login");
  if (!password || !loginField || !lines.length) throw new ClientError("validation", "The selected password reset accounts are unavailable.");
  const node = el("div", undefined, "password-reset-rows");
  const rows: { login: string; input: HTMLInputElement; show(visible: boolean): void; clear(): void }[] = [];
  for (const line of lines) {
    const login = line["user_login"], id = line["id"];
    if (typeof login !== "string" || typeof id !== "number") throw new ClientError("server", "A selected password reset account is missing its login or identity.");
    const group = el("fieldset", undefined, "password-reset-target");
    const account = line["user_id"];
    const name = account && typeof account === "object" && "display_name" in account && typeof account.display_name === "string" ? account.display_name : "";
    const legend = el("legend", name && name !== login ? t("{name} ({login})", { name, login }) : login);
    const input = el("input");
    input.type = "password";
    input.name = `new_passwd_${id}`;
    input.autocomplete = `section-reset${id} new-password`;
    input.required = lines.length === 1;
    const shell = fieldShell({ ...password, required: input.required }, input);
    rows.push({ login, input, show: wrapPassword(input, password.label), clear: shell.clear });
    group.append(legend, shell.node);
    node.append(group);
  }
  // The server trims a password and skips a blank one.
  const filled = (): [string, string][] => rows.map(({ login, input }): [string, string] => [login, input.value.trim()]).filter(([, text]) => text);
  const status = el("p"), notice = el("p", t("These passwords are shown only here and only now, so copy or download the list first."));
  status.setAttribute("role", "status"); notice.setAttribute("role", "status");
  status.hidden = notice.hidden = true;
  const generate = button(t("Generate passwords"), () => {
    for (const { input, show, clear } of rows) { input.value = generatePassword(); show(true); clear(); }
    notice.hidden = false;
    refresh();
  });
  const copy = button(t("Copy list"), async () => {
    let result = t("List copied.");
    try { await navigator.clipboard.writeText(passwordList(filled())); }
    catch { result = t("The browser did not allow copying. Download the list instead."); }
    status.textContent = result; status.hidden = false;
  });
  const download = button(t("Download list"), () => saveFile(new Blob([passwordList(filled())], { type: "text/csv;charset=utf-8" }), "passwords.csv"));
  const refresh = (): void => { copy.disabled = download.disabled = !filled().length; status.hidden = true; };
  node.addEventListener("input", refresh);
  refresh();
  const tools = el("div", undefined, "password-reset-tools");
  tools.append(generate, copy, download);
  node.prepend(el("p", t("A password change is not enforced, so ask each person to change the password after the first sign-in.")), tools, notice, status);
  if (lines.length > 1) node.prepend(el("p", t("Leave a password blank to keep it unchanged.")));
  return { node, dispose: () => { for (const input of node.querySelectorAll("input")) input.value = ""; } };
}

/** Password managers and keyboard submission can bypass the scalar widget's blur/change event. */
export function passwordFormValues(kind: PasswordSubmission, form: HTMLFormElement, values: Record<string, unknown>): Record<string, unknown> {
  function read(name: string): string {
    const field = form.elements.namedItem(name);
    if (!(field instanceof HTMLInputElement)) throw new ClientError("validation", "A password input is missing. Reopen this dialog.");
    return field.value;
  }
  if (kind === "confirm_identity") return { password: read("password") };
  if (kind === "change_own") return { new_password: read("new_password"), confirm_password: read("confirm_password") };
  const rows = values["user_ids"];
  if (!Array.isArray(rows)) throw new ClientError("validation", "The reset wizard holds no selected users.");
  return { user_ids: rows.map(line => ({ id: line.id, new_passwd: read(`new_passwd_${line.id}`) })) };
}
