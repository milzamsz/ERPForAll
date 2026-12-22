/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { t as clientText } from "./conversation-i18n.js";
import { icon, type IconName } from "@erpforall/client";
import type { AssistantMessage } from "./assistant-session.js";

export function signal(): HTMLElement {
  const mark = document.createElement("span");
  mark.className = "ai-signal";
  mark.setAttribute("aria-hidden", "true");
  mark.append(...Array.from({ length: 5 }, () => document.createElement("i")));
  return mark;
}

export function starter(glyph: IconName, label: string, choose: () => void) {
  const button = document.createElement("button");
  button.type = "button";
  button.className = "ai-chat-chip";
  const text = document.createElement("span");
  text.textContent = label;
  button.append(icon(glyph), text, icon("chevron-right"));
  button.onclick = choose;
  return button;
}

/** Keep a typed follow-up when inserting a suggested question, even across panes. */
export function insertDraft(input: HTMLTextAreaElement, text: string) {
  input.value = [input.value.trimEnd(), text].filter(Boolean).join("\n");
  input.dispatchEvent(new Event("input", { bubbles: true }));
  input.focus();
  input.setSelectionRange(input.value.length, input.value.length);
}

export function messageTools(host: HTMLElement, item: AssistantMessage, input: HTMLTextAreaElement, t = clientText) {
  if (item.state === "pending") {
    host.classList.add("ai-awaiting");
    host.prepend(signal());
    return;
  }
  if (item.state === "error") { host.classList.add("ai-failed"); return; }
  const question = item.role === "user";
  if (!question && (item.text.includes("```erp-view") || item.proposal)) return;
  const button = document.createElement("button");
  button.type = "button";
  button.className = "ai-message-tool";
  const label = document.createElement("span");
  label.setAttribute("role", "status");
  label.textContent = question ? t("Edit as draft") : t("Copy answer");
  button.append(icon(question ? "refresh-cw" : "files"), label);
  button.onclick = async () => {
    if (question) { insertDraft(input, item.text); return; }
    try {
      await navigator.clipboard.writeText(item.text);
      label.textContent = t("Copied");
    } catch {
      label.textContent = t("Copy unavailable. Select the answer to copy.");
    }
  };
  host.append(button);
}
