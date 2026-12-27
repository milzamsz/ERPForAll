/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import {
  el,
  errorMessage,
  icon,
  newRequestId,
  registerSystrayItem,
  t,
  type SystrayEnvironment,
} from "@erpforall/client";
import { instant } from "./time.js";

interface Alert {
  id: number;
  name: string;
  start: string;
  /** How many meetings of the series this entry stands for. */
  meetings: number;
}
interface Alerts {
  company_id: number;
  invitations: Alert[];
  reminders: Alert[];
  cancellations: Alert[];
  truncated: boolean;
}

/** The replies to one meeting, or to it and every later meeting of its series. */
export function replies(following: boolean) {
  return following
    ? ([
        ["accepted", t("Accept this and following meetings")],
        ["tentative", t("Maybe for this and following meetings")],
        ["declined", t("Decline this and following meetings")],
      ] as const)
    : ([
        ["accepted", t("Accept")],
        ["tentative", t("Maybe")],
        ["declined", t("Decline")],
      ] as const);
}

export function renderAlerts(env: SystrayEnvironment) {
  const root = el("div", undefined, "calendar-alerts");
  const trigger = el("button", undefined, "erp-button");
  trigger.type = "button";
  trigger.append(icon("calendar-days"));
  trigger.setAttribute("aria-label", t("Meeting invitations and reminders"));
  trigger.setAttribute("aria-expanded", "false");
  const count = el("span"),
    panel = el("section", undefined, "calendar-alert-panel");
  panel.setAttribute("aria-label", t("Meeting invitations and reminders"));
  panel.hidden = true;
  trigger.append(count);
  root.append(trigger, panel);
  const controller = new AbortController();
  const announced = new Set<string>();
  let request = 0,
    busy = false;
  const language = typeof env.context?.lang === "string" ? env.context.lang.replaceAll("_", "-") : undefined;
  const zone = typeof env.context?.tz === "string" ? env.context.tz : "UTC";
  const format = new Intl.DateTimeFormat(language, {
    dateStyle: "short",
    timeStyle: "short",
    timeZone: zone,
  });
  function button(label: string, act: () => Promise<void>) {
    const item = el("button", label, "erp-button");
    item.type = "button";
    item.onclick = () =>
      env.run?.(async () => {
        item.disabled = true;
        try {
          await act();
        } finally {
          item.disabled = false;
        }
      });
    return item;
  }
  function show(data: Alerts) {
    panel.replaceChildren();
    const n = data.invitations.length + data.reminders.length + data.cancellations.length;
    count.textContent = n ? String(n) + (data.truncated ? "+" : "") : "";
    trigger.setAttribute(
      "aria-label",
      t("Meeting invitations and reminders") + (n ? " · " + count.textContent : ""),
    );
    for (const [label, rows, kind] of [
      [t("Meeting reminders"), data.reminders, "reminder"],
      [t("Invitations awaiting your reply"), data.invitations, "invitation"],
      [t("Cancelled meetings"), data.cancellations, "cancellation"],
    ] as const) {
      if (!rows.length) continue;
      panel.append(el("h3", label));
      for (const row of rows) {
        const article = el("article"),
          at = format.format(instant(row.start));
        article.append(el("strong", row.name), el("p", at));
        if (row.meetings > 1)
          article.append(el("p", t("{count} meetings of this series", { count: String(row.meetings) })));
        if (kind === "invitation") {
          for (const following of row.meetings > 1 ? [false, true] : [false])
            for (const [response, title] of replies(following)) {
              article.append(
                button(title, async () => {
                  await env.rpc!.call(
                    "calendar.event",
                    "respond",
                    { event_id: row.id, response, following, context: env.context ?? {} },
                    {
                      write: true,
                      idempotencyKey: newRequestId(),
                      signal: controller.signal,
                    },
                  );
                  await load();
                }),
              );
            }
        } else if (kind === "reminder") {
          const key = [env.userId, data.company_id, row.id, row.start].join(":");
          if (!announced.has(key)) {
            announced.add(key);
            env.messages?.notifications.add(t("Meeting reminder") + " · " + row.name + " · " + at);
          }
        }
        panel.append(article);
      }
    }
    if (!n) panel.append(el("p", t("You have no meeting alerts.")));
    if (data.truncated) panel.append(el("p", t("Showing the first 50 alerts in each section.")));
  }
  async function load() {
    const sequence = ++request;
    try {
      const result = (await env.rpc!.call(
        "calendar.event",
        "my_alerts",
        { context: env.context ?? {} },
        { signal: controller.signal },
      )) as Alerts;
      if (sequence !== request || controller.signal.aborted) return;
      show(result);
    } catch (error) {
      if (sequence !== request || controller.signal.aborted) return;
      count.textContent = "";
      panel.replaceChildren(el("p", errorMessage(error)), button(t("Retry"), load));
    }
  }
  function close() {
    panel.hidden = true;
    trigger.setAttribute("aria-expanded", "false");
  }
  function onOtherSystrayOpen(event: Event) {
    if ((event as CustomEvent<string>).detail !== "calendar.alerts" && !panel.hidden) close();
  }
  document.addEventListener("erp:systray-open", onOtherSystrayOpen);
  trigger.onclick = () => {
    if (!panel.hidden) {
      close();
      return;
    }
    document.dispatchEvent(new CustomEvent("erp:systray-open", { detail: "calendar.alerts" }));
    panel.hidden = false;
    trigger.setAttribute("aria-expanded", "true");
    void load();
  };
  root.onkeydown = (event) => {
    if (event.key === "Escape") {
      close();
      trigger.focus();
    }
  };
  function outside(event: PointerEvent) {
    if (event.target instanceof Node && !root.contains(event.target)) close();
  }
  document.addEventListener("pointerdown", outside);
  async function refresh() {
    if (busy || document.visibilityState === "hidden") return;
    busy = true;
    try {
      await load();
    } finally {
      busy = false;
    }
  }
  document.addEventListener("visibilitychange", refresh);
  const timer = window.setInterval(() => void refresh(), 60000);
  void refresh();
  return {
    node: root,
    dispose() {
      controller.abort();
      window.clearInterval(timer);
      document.removeEventListener("erp:systray-open", onOtherSystrayOpen);
      document.removeEventListener("pointerdown", outside);
      document.removeEventListener("visibilitychange", refresh);
      root.remove();
    },
  };
}
registerSystrayItem("calendar.alerts", {
  sequence: 73,
  requiresApp: "calendar",
  isDisplayed: (env) => Boolean(env.userId && env.rpc && env.run),
  render: renderAlerts,
});
