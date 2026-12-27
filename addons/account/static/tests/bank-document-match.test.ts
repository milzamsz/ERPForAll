/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { beforeAll, describe, expect, it, vi } from "vitest";
import type { WidgetEnvironment } from "@erpforall/client";
import matcherStyles from "../src/bank-document-match.css?raw";
import {
  bankDocumentMatch,
  candidateDomain,
  matchPreview,
} from "../src/bank-document-match.js";

const row = {
  id: 44,
  name: "BILL/044",
  ref: "PO/5",
  partner_id: [7, "Kopi Jaya"],
  currency_id: [2, "IDR"],
  amount_residual: "800000",
  invoice_date_due: "2026-12-10",
};
function setup(
  call: WidgetEnvironment["rpc"]["call"],
  extra: Partial<WidgetEnvironment> = {},
) {
  const change = vi.fn(),
    report = vi.fn();
  const handle = bankDocumentMatch({
    field: { name: "matched_move_id", kind: "many2one", readonly: false },
    values: {
      amount: "-600000",
      currency_id: [2, "IDR"],
      company_id: [3, "Gerai"],
    },
    context: { allowed_company_ids: [3, 8] },
    value: false,
    mode: "edit",
    rpc: { call },
    change,
    report,
    run: (job: () => Promise<void>) => void job(),
    ...extra,
  } as WidgetEnvironment);
  document.body.append(handle.node);
  return { handle, change, report };
}
function find(root: ParentNode, text: string) {
  const result = [...root.querySelectorAll("button")].find(
    (b) => b.textContent === text,
  );
  if (!result) throw new Error("Missing button " + text);
  return result;
}
describe("bank statement document matching", () => {
  // jsdom does not implement the native modal/top-layer API.
  beforeAll(() =>
    Object.defineProperties(HTMLDialogElement.prototype, {
      showModal: {
        configurable: true,
        value(this: HTMLDialogElement) {
          this.open = true;
        },
      },
      close: {
        configurable: true,
        value(this: HTMLDialogElement) {
          this.open = false;
        },
      },
    }),
  );
  it("filters by company and cash direction and allows only supported currency pairs", () => {
    const inbound = candidateDomain(3, 2, 2, false, "");
    expect(inbound).toContainEqual(["company_id", "=", 3]);
    expect(inbound).toContainEqual(["state", "=", "posted"]);
    expect(inbound).toContainEqual([
      "move_type",
      "in",
      ["out_invoice", "in_refund", "out_receipt"],
    ]);
    expect(
      inbound.some((v) => Array.isArray(v) && v[0] === "currency_id"),
    ).toBe(false);
    const outbound = candidateDomain(3, 2, 7, true, "  INV  ");
    expect(outbound).toContainEqual([
      "move_type",
      "in",
      ["in_invoice", "out_refund", "in_receipt"],
    ]);
    expect(outbound).toContainEqual(["currency_id", "in", [2, 7]]);
    expect(outbound).toContainEqual(["partner_id.name", "ilike", "INV"]);
  });
  it("calculates exact and partial matches, statement excess and cross-currency guidance", () => {
    expect(matchPreview("800000", 2, row, String)).toBe("Exact match");
    expect(matchPreview("-600000", 2, row, String)).toBe(
      "Remaining on document · 200000 IDR",
    );
    expect(matchPreview("-900000", 2, row, String)).toBe(
      "Unapplied statement amount · 100000 IDR",
    );
    expect(
      matchPreview(
        "-0.01",
        2,
        { ...row, amount_residual: "9007199254740993.21" },
        String,
      ),
    ).toBe("Remaining on document · 9007199254740993.2 IDR");
    expect(matchPreview("-50", 7, row, String)).toContain("exchange rate");
  });
  it("previews the selected row and stages only the match after explicit selection", async () => {
    const call = vi.fn(async (model: string, method: string) => {
      expect(method).toBe("search_read");
      return model === "res.company" ? [{ currency_id: [2, "IDR"] }] : [row];
    });
    const { handle, change } = setup(call);
    try {
      const launcher = find(handle.node, "Find invoice or bill");
      launcher.click();
      const modal = document.querySelector("dialog")!;
      const search = modal.querySelector("input[type=search]")!;
      expect(document.activeElement).toBe(search);
      const apply = find(modal, "Use selected document");
      expect(apply.disabled).toBe(true);
      await vi.waitFor(() => expect(modal.textContent).toContain("BILL/044"));
      expect(modal.querySelector<HTMLElement>(".bank-match-page")!.hidden).toBe(
        true,
      );
      const radio = modal.querySelector<HTMLInputElement>("input[type=radio]")!;
      radio.click();
      expect(modal.querySelector("footer")!.textContent).toContain("200");
      expect(apply.disabled).toBe(false);
      expect(change).not.toHaveBeenCalled();
      apply.click();
      expect(document.querySelector("dialog")).toBeNull();
      expect(document.activeElement).toBe(launcher);
      expect(change).toHaveBeenCalledExactlyOnceWith({
        id: 44,
        display_name: "BILL/044",
      });
    } finally {
      handle.dispose();
      handle.node.remove();
    }
  });
  it("opens after the form's own changes, on the amount they left", async () => {
    const values = {
      amount: "600000" as string | false,
      currency_id: [2, "IDR"],
      company_id: [3, "Gerai"],
    };
    const jobs: (() => Promise<void>)[] = [];
    const call = vi.fn(
      async (model: string, _method: string, _args: Record<string, unknown>) =>
        model === "res.company" ? [{ currency_id: [2, "IDR"] }] : [row],
    );
    const { handle } = setup(call, { values, run: (job) => jobs.push(job) });
    try {
      find(handle.node, "Find invoice or bill").click();
      expect(document.querySelector("dialog")).toBeNull();
      values.amount = "-700000";
      await jobs[0]!();
      const modal = document.querySelector("dialog")!;
      expect(modal.textContent).toContain("Money out · 700,000 IDR");
      await vi.waitFor(() => expect(modal.textContent).toContain("BILL/044"));
      expect(call.mock.calls.at(-1)![2]["domain"]).toContainEqual([
        "move_type",
        "in",
        ["in_invoice", "out_refund", "in_receipt"],
      ]);
      modal.dispatchEvent(new Event("cancel", { cancelable: true }));
      values.amount = false;
      await jobs[0]!();
      expect(document.querySelector("dialog")).toBeNull();
      expect(handle.node.textContent).toContain(
        "enter a nonzero statement amount",
      );
    } finally {
      handle.dispose();
      handle.node.remove();
    }
  });
  it("cannot select stale search results and restores focus after Escape", async () => {
    let resolve: (x: unknown[]) => void = () => {};
    let requests = 0;
    const call = vi.fn(async (model: string) => {
      if (model === "res.company") return [{ currency_id: [2, "IDR"] }];
      if (++requests === 1)
        return new Promise<unknown[]>((r) => {
          resolve = r;
        });
      return [];
    });
    const { handle, change } = setup(call);
    try {
      const opener = find(handle.node, "Find invoice or bill");
      opener.click();
      const modal = document.querySelector("dialog")!;
      await vi.waitFor(() => expect(requests).toBe(1));
      const input =
        modal.querySelector<HTMLInputElement>("input[type=search]")!;
      input.value = "xyz";
      input.dispatchEvent(new Event("input"));
      input.dispatchEvent(
        new KeyboardEvent("keydown", {
          key: "Enter",
          cancelable: true,
          bubbles: true,
        }),
      );
      await vi.waitFor(() =>
        expect(modal.textContent).toContain("No matching open documents."),
      );
      resolve([row]);
      await new Promise((r) => setTimeout(r, 0));
      expect(modal.querySelector("input[type=radio]")).toBeNull();
      modal.dispatchEvent(new Event("cancel", { cancelable: true }));
      expect(document.activeElement).toBe(opener);
      expect(change).not.toHaveBeenCalled();
    } finally {
      handle.dispose();
      handle.node.remove();
    }
  });
  it("restores the current match and shows the pager and retry only when needed", async () => {
    const css = document.createElement("style");
    css.textContent = ".erp-button { display: inline-flex; }" + matcherStyles;
    document.head.append(css);
    const call = vi.fn(
      async (model: string, _method: string, args: Record<string, unknown>) => {
        if (model === "res.company") return [{ currency_id: [2, "IDR"] }];
        if (args["limit"] === 1 || args["offset"] === 15) return [row];
        return Array.from({ length: 16 }, (_, i) => ({ ...row, id: 44 + i }));
      },
    );
    const { handle, change } = setup(call, { value: [44, row.name] });
    try {
      const launcher = find(handle.node, "Change match");
      expect(launcher.dataset["focusKey"]).toBe("matched_move_id");
      expect(find(handle.node, "Clear match").dataset["focusReturn"]).toBe(
        "matched_move_id",
      );
      launcher.click();
      const modal = document.querySelector("dialog")!;
      await vi.waitFor(() =>
        expect(modal.querySelector("input[type=radio]:checked")).not.toBeNull(),
      );
      expect(modal.textContent).toContain("Current match · BILL/044");
      expect(getComputedStyle(find(modal, "Retry search")).display).toBe(
        "none",
      );
      expect(find(modal, "Previous").disabled).toBe(true);
      expect(find(modal, "Next").disabled).toBe(false);
      find(modal, "Next").click();
      await vi.waitFor(() =>
        expect(find(modal, "Previous").disabled).toBe(false),
      );
      expect(find(modal, "Next").disabled).toBe(true);
      expect(modal.querySelector<HTMLElement>(".bank-match-page")!.hidden).toBe(
        false,
      );
      find(modal, "Cancel").click();
      expect(change).not.toHaveBeenCalled();
    } finally {
      handle.dispose();
      handle.node.remove();
      css.remove();
    }
  });
  it("offers retry after errors and keeps reconciled documents read-only", async () => {
    const call = vi
      .fn()
      .mockRejectedValueOnce(new Error("Journal access denied"))
      .mockResolvedValueOnce([{ currency_id: [2, "IDR"] }])
      .mockResolvedValueOnce([row]);
    const { handle } = setup(call);
    try {
      find(handle.node, "Find invoice or bill").click();
      const modal = document.querySelector("dialog")!;
      await vi.waitFor(() =>
        expect(modal.textContent).toContain("Journal access denied"),
      );
      find(modal, "Retry search").click();
      await vi.waitFor(() => expect(modal.textContent).toContain("BILL/044"));
    } finally {
      handle.dispose();
      handle.node.remove();
    }
    const readonly = setup(call, {
      value: [44, "BILL/044"],
      values: { is_reconciled: true },
    });
    expect(readonly.handle.node.textContent).toBe("BILL/044");
    expect(readonly.handle.node.querySelector("button")).toBeNull();
    readonly.handle.dispose();
    readonly.handle.node.remove();
  });
});
