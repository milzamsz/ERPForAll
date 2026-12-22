/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { t } from "./conversation-i18n.js";
import { icon, type ScreenAction, type SystrayEnvironment } from "@erpforall/client";

type Choice = Pick<ScreenAction, "id" | "token">;

/** A local command picker and model proposals use the same live bindings. No menu text leaves the tab. */
export function screenControls(env: SystrayEnvironment, editor: HTMLTextAreaElement, minimize: () => void) {
  const trigger = document.createElement("button");
  trigger.type = "button";
  trigger.className = "ai-controls-trigger";
  trigger.append(icon("sliders-horizontal"));
  trigger.title = t("Screen actions and menus (/)");
  trigger.setAttribute("aria-label", trigger.title);
  trigger.setAttribute("aria-expanded", "false");
  trigger.hidden = !env.screenActions && !env.findMenus;
  const panel = document.createElement("div");
  panel.className = "ai-controls-panel";
  panel.hidden = true;
  panel.id = "ai-local-controls";
  trigger.setAttribute("aria-controls", panel.id);
  const search = document.createElement("input");
  search.type = "search";
  search.placeholder = t("Find a control or menu…");
  search.setAttribute("aria-label", t("Find a control or menu"));
  search.maxLength = 160;
  const list = document.createElement("div");
  list.className = "ai-controls-list";
  const status = document.createElement("small");
  status.setAttribute("role", "status");
  panel.append(search, list, status);

  const close = () => {
    panel.hidden = true;
    trigger.setAttribute("aria-expanded", "false");
    list.replaceChildren();
    search.value = "";
  };
  const controls = () => env.screenActions?.() ?? [];
  const live = (choice: Choice) => controls().find(item => item.id === choice.id && item.token === choice.token);
  const finish = () => {
    close();
    if (typeof matchMedia === "function" && matchMedia("(max-width: 768px)").matches) minimize();
  };
  const button = (label: string, run: () => void) => {
    const node = document.createElement("button");
    node.type = "button";
    node.textContent = label;
    node.onclick = run;
    return node;
  };
  const proposal = (choice: Choice, label = live(choice)?.label) => {
    const stale = () => {
      node.disabled = true;
      node.textContent = t("Screen changed. Open actions to choose again.");
    };
    const node = button(label ?? "", () => {
      if (!live(choice)?.invoke()) { stale(); return; }
      node.disabled = true;
      finish();
    });
    node.className = "ai-screen-proposal";
    if (!label) stale();
    return node;
  };
  const refresh = () => {
    if (panel.hidden) return;
    const query = search.value.trim().toLocaleLowerCase();
    list.replaceChildren();
    for (const { id, label, token } of controls()) {
      if (!label.toLocaleLowerCase().includes(query)) continue;
      list.append(proposal({ id, token }, label));
    }
    if (query) {
      for (const menu of env.findMenus?.(query) ?? []) {
        const item = button(menu.label, () => { finish(); menu.open(); });
        item.prepend(icon("chevron-right"));
        list.append(item);
      }
    }
    status.textContent = list.childElementCount ? t("Local actions · No message sent") :
      query ? t("No matching controls or menus.") : t("Type to find a menu.");
  };
  const open = () => {
    panel.hidden = false;
    trigger.setAttribute("aria-expanded", "true");
    refresh();
    search.focus();
    panel.scrollIntoView?.({ block: "nearest" });
  };
  trigger.onclick = () => { if (panel.hidden) open(); else { close(); editor.focus(); } };
  search.oninput = refresh;
  panel.onkeydown = event => {
    if (event.isComposing) return;
    if (event.key === "Escape") {
      event.preventDefault(); event.stopPropagation(); close(); editor.focus();
    } else if (event.key === "Enter" && event.target === search) {
      event.preventDefault();
      list.querySelector<HTMLButtonElement>("button:enabled")?.click();
    } else if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      const nodes = [search, ...list.querySelectorAll<HTMLButtonElement>("button:enabled")];
      const index = nodes.indexOf(document.activeElement as HTMLInputElement);
      nodes[(index + (event.key === "ArrowDown" ? 1 : -1) + nodes.length) % nodes.length]?.focus();
    }
  };
  editor.addEventListener("keydown", event => {
    if (!trigger.hidden && !event.isComposing && event.key === "/" && !editor.value && !event.metaKey && !event.ctrlKey && !event.altKey) {
      event.preventDefault();
      open();
    }
  });
  editor.addEventListener("beforeinput", event => {
    if (!trigger.hidden && !event.isComposing && event.inputType === "insertText" && event.data === "/" && !editor.value && event.cancelable) {
      event.preventDefault();
      open();
    }
  });
  editor.addEventListener("focus", close);
  return { trigger, panel, refresh, close, proposal, choices: () => controls().map(({ id, token }) => ({ id, token })) };
}
