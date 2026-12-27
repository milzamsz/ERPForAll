/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { expect, it, vi } from "vitest";
import type { ClientActionEnvironment, WidgetEnvironment } from "@erpforall/client";
import { documentPreviewField, workspace } from "../src/client.js";

it("opens an authorized folder with a bounded metadata query and loads version history only on selection", async () => {
  const host = document.createElement("div"),
    run = (job: () => Promise<void>) => void job(),
    calls: { model: string; args: Record<string, unknown> }[] = [];
  const rpc = {
    call: vi.fn(async (model, method, args) => {
      if (model === "ir.config.setting") return { wire_major: 1, values: [
        { key: "web.document_viewer_max_pages", value: 2000 }, { key: "web.document_viewer_print_max_pages", value: 100 },
      ] };
      if (method === "erp_favorites") return [];
      if (method === "erp_share_reader") return true;
      expect(method).toBe("web_search_read");
      calls.push({ model, args });
      if (model === "documents.folder")
        return {
          records: JSON.stringify(args.domain).includes('"parent_id","=",false')
            ? [{ id: 10, name: "Finance", private: true }]
            : [],
          length: 1,
        };
      if (model === "documents.version")
        return {
          records: [
            {
              id: 4,
              sequence: 1,
              attachment_id: 5,
              name: "Summary.pdf",
              mimetype: "application/pdf",
              file_size: 100,
            },
          ],
          length: 1,
        };
      return {
        records: [
          {
            id: 2,
            current_version_id: { id: 4, attachment_id: 5 },
            name: "Summary.pdf",
            mimetype: "application/pdf",
            file_size: 100,
          },
        ],
        length: 1,
      };
    }),
  };
  const env = {
    rpc,
    host,
    currentCompanyId: 7,
    editorLocale: { lang: "en_US" },
    run,
    notice: vi.fn(),
    messages: { dialogs: {} },
    open: vi.fn(),
  } as unknown as ClientActionEnvironment;
  const handle = await workspace(env);
  const button = (s: string) => [...host.querySelectorAll("button")].find((b) => b.textContent === s)!;
  expect(calls.map((c) => c.model)).not.toContain("documents.version");
  expect(host.querySelector('button[aria-label="Preview Summary.pdf"]')).not.toBeNull();
  const grid = host.querySelector<HTMLButtonElement>('button[aria-label="Grid view"]')!;
  grid.click();
  expect(grid.getAttribute("aria-pressed")).toBe("true");
  expect(host.querySelector(".documents-workspace")?.getAttribute("data-layout")).toBe("grid");
  const rail = host.querySelector("aside.search-panel")!;
  const toggle = rail.querySelector<HTMLButtonElement>(".search-panel-toggle")!;
  expect(toggle.getAttribute("aria-expanded")).toBe("true");
  toggle.click();
  expect(rail.querySelector<HTMLElement>(".search-panel-sections")!.hidden).toBe(true);
  button("Upload files").click();
  expect(toggle.getAttribute("aria-expanded")).toBe("true");
  expect(button("Finance").title).toBe("Finance");
  expect(button("Choose files").disabled).toBe(true);
  button("Finance").click();
  expect(button("Choose files").disabled).toBe(false);
  expect(host.querySelector(".document-heading h1")?.textContent).toBe("Finance");
  expect(host.querySelector(".document-count")?.textContent).toBe("");
  expect(host.querySelectorAll("tbody tr")).toHaveLength(0);
  await vi.waitFor(() =>
    expect(
      calls.some(
        (c) => c.model === "documents.document" && JSON.stringify(c.args.domain).includes('"folder_id","=",10'),
      ),
    ).toBe(true),
  );
  const sharing = host.querySelector<HTMLDetailsElement>(".document-sharing")!;
  expect(sharing.hidden).toBe(false);
  const login = sharing.querySelector("input")!;
  login.value = "reader@example.test";
  button("Grant access").click();
  await vi.waitFor(() => expect(rpc.call).toHaveBeenCalledWith("documents.folder", "erp_share_reader", {
    ids: [10], login: "reader@example.test", enabled: true, context: { allowed_company_ids: [7], active_test: false },
  }, { write: true }));
  button("Summary.pdf").click();
  await vi.waitFor(() => expect(host.textContent).toContain("Version history"));
  expect(host.querySelector("a")?.getAttribute("href")).toBe("/erp/content/5?download=true");
  button("Open record").click();
  expect(env.open).toHaveBeenCalledWith({
    type: "ir.actions.act_window", name: "Document", res_model: "documents.document", res_id: 2,
    views: [[false, "form"]], target: "current",
  });
  button("Version details").click();
  expect(env.open).toHaveBeenCalledWith({
    type: "ir.actions.act_window", name: "Version details", res_model: "documents.version", res_id: 4,
    views: [[false, "form"]], target: "current",
  });
  expect(host.querySelector("tr[data-inspected]")).not.toBeNull();
  host.querySelector<HTMLButtonElement>('button[aria-label="Close file details"]')!.click();
  expect(host.querySelector("tr[data-inspected]")).toBeNull();
  expect(host.querySelector<HTMLElement>(".document-details")?.hidden).toBe(true);
  expect(calls.every((c) => (c.args.limit as number) <= 60)).toBe(true);
  expect(rpc.call.mock.calls.filter(([model]) => model === "ir.config.setting")).toHaveLength(1);
  handle.dispose();
  expect(host.children.length).toBe(0);
});

it("opens a new file request in its folder and assigns an open request by account login", async () => {
  const host = document.createElement("div");
  const open = vi.fn(), openAction = vi.fn();
  let pending = Promise.resolve(), revoked = false;
  const notice = vi.fn();
  const call = vi.fn(async (model, method, args) => {
    if (method === "erp_assign_user") return true;
    if (method === "erp_revoke_public") return revoked;
    if (model === "documents.folder" && JSON.stringify(args.domain).includes('"parent_id","=",false'))
      return { records: [{ id: 12, name: "Intake" }], length: 1 };
    if (model === "documents.request") return { records: [{ id: 19, name: "Proof", state: "open", assignee_id: { id: 4, display_name: "Budi" } }], length: 1 };
    return { records: [], length: 0 };
  });
  const handle = await workspace({
    rpc: { call }, host, open, openAction, currentCompanyId: 7, editorLocale: { lang: "en_US" },
    run: (job: () => Promise<void>) => { pending = job(); }, notice,
  } as unknown as ClientActionEnvironment);
  const action = (label: string) => [...host.querySelectorAll("button")].find((item) => item.textContent === label)!;
  action("Intake").click();
  const mode = host.querySelector<HTMLSelectElement>('[aria-label="File status"]')!;
  mode.value = "requests";
  mode.dispatchEvent(new Event("change"));
  await vi.waitFor(() => expect(host.textContent).toContain("Proof"));
  action("Request a file").click();
  await pending;
  expect(openAction).toHaveBeenCalledWith({
    xmlId: "documents.request_action", viewMode: "form", domain: [], context: { default_folder_id: 12 },
  });
  action("Proof").click();
  await pending;
  expect(open).toHaveBeenCalledWith({
    type: "ir.actions.act_window", name: "File request", res_model: "documents.request", res_id: 19,
    views: [[false, "form"]], target: "current",
  });
  host.querySelector<HTMLInputElement>("tbody details input")!.value = "records@example.test";
  action("Assign").click();
  await pending;
  await vi.waitFor(() => expect(call).toHaveBeenCalledWith("documents.request", "erp_assign_user", expect.objectContaining({
    ids: [19], login: "records@example.test",
  }), { write: true }));
  expect(host.querySelector("tbody")!.textContent).toContain("Budi");
  for (const text of ["No link was revoked.", "Links revoked."]) {
    revoked = text === "Links revoked.";
    action("Revoke links").click();
    await pending;
    expect(notice).toHaveBeenLastCalledWith(text);
  }
  handle.dispose();
});

it("clears stale records on access refusal and allows retrying the same collection", async () => {
  const host = document.createElement("div");
  let refused = true;
  const call = vi.fn(async (model: string) => {
    if (model === "documents.folder") return { length: 0, records: [] };
    if (refused) throw new Error("Access denied for this folder.");
    return { length: 1, records: [{ id: 4, name: "Visible.txt", mimetype: "text/plain" }] };
  });
  const env = {
    host, currentCompanyId: 4, editorLocale: { lang: "id_ID" }, rpc: { call },
    run: (job: () => Promise<void>) => void job(), notice: vi.fn(),
  } as unknown as ClientActionEnvironment;
  const handle = await workspace(env);
  const notice = host.querySelector<HTMLElement>(".document-load-state")!;
  expect(notice.textContent).toContain("Access denied for this folder.");
  expect(host.querySelectorAll("tbody tr")).toHaveLength(0);
  refused = false;
  notice.querySelector("button")!.click();
  await vi.waitFor(() => expect(notice.hidden).toBe(true));
  expect(host.querySelector(".document-filename")?.textContent).toBe("Visible.txt");
  expect(host.querySelector(".document-heading h1")?.textContent).toBe("Semua dokumen");
  handle.dispose();
});

it("searches a pasted filename or Enter immediately and coalesces typing and IME composition", async () => {
  const host = document.createElement("div");
  const terms: string[] = [];
  const call = vi.fn(async (model, _method, args) => {
    if (model === "documents.document") {
      const filter = args.domain.find((item: string[]) => item[0] === "name");
      if (filter) terms.push(filter[2]);
    }
    return { records: [], length: 0 };
  });
  const handle = await workspace({
    host, rpc: { call }, currentCompanyId: 1, editorLocale: { lang: "en_US" },
    run: (job: () => Promise<void>) => void job(), notice: vi.fn(),
  } as unknown as ClientActionEnvironment);
  const search = host.querySelector<HTMLInputElement>('input[type="search"]')!;
  function input(value: string, type: string, data: string, composing = false) {
    search.value = value;
    search.dispatchEvent(new InputEvent("input", { inputType: type, data, isComposing: composing }));
  }
  vi.useFakeTimers();
  try {
    input("File.pdf", "insertFromPaste", "File.pdf");
    expect(terms).toEqual(["File.pdf"]);
    input("a", "insertText", "a");
    input("ab", "insertText", "b");
    expect(terms).toEqual(["File.pdf"]);
    search.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter" }));
    expect(terms).toEqual(["File.pdf", "ab"]);
    vi.advanceTimersByTime(150);
    expect(terms).toHaveLength(2);
    input("契約", "insertCompositionText", "契約", true);
    vi.advanceTimersByTime(150);
    expect(terms).toHaveLength(2);
    search.dispatchEvent(new Event("compositionend"));
    expect(terms.at(-1)).toBe("契約");
  } finally {
    handle.dispose();
    vi.useRealTimers();
  }
});

it("documents.preview form widget renders Preview and Download buttons and opens the document viewer", async () => {
  const attach = vi.fn(() => ({ close: vi.fn() }));
  const rpc = {
    call: vi.fn(async (model, method) => {
      if (model === "ir.config.setting") {
        return { wire_major: 1, values: [{ key: "web.document_viewer_max_pages", value: 2000 }, { key: "web.document_viewer_print_max_pages", value: 100 }] };
      }
      if (model === "documents.version" && method === "web_read") {
        return [{ id: 12, attachment_id: { id: 88, display_name: "Contract.pdf" }, name: "Contract.pdf", mimetype: "application/pdf" }];
      }
      throw new Error(`unexpected ${model}.${method}`);
    }),
  };
  const env = {
    field: {
      name: "current_version_id",
      kind: "many2one",
      label: "Current Version",
      widget: "documents.preview",
      required: false,
      readonly: true,
      relation: "documents.version",
      relationField: null,
      selection: null,
    },
    value: { id: 12, display_name: "Contract.pdf" },
    values: { id: 3, name: "Contract.pdf", mimetype: "application/pdf", current_version_id: { id: 12, display_name: "Contract.pdf" } },
    model: "documents.document",
    viewContext: "form",
    rpc,
    context: { allowed_company_ids: [1] },
    editorLocale: { lang: "en_US", tz: "UTC", date_format: "", time_format: "" },
    messages: { dialogs: { attach } },
    run: (job: () => Promise<void>) => void job(),
    change: vi.fn(),
  } as unknown as WidgetEnvironment;

  const handle = documentPreviewField(env);
  try {
    const previewBtn = handle.node.querySelector<HTMLButtonElement>(".document-form-preview-btn")!;
    const downloadBtn = handle.node.querySelector<HTMLButtonElement>(".document-form-download-btn")!;
    expect(previewBtn).not.toBeNull();
    expect(downloadBtn).not.toBeNull();
    previewBtn.click();
    await vi.waitFor(() => expect(attach).toHaveBeenCalledTimes(1));
    expect(rpc.call).toHaveBeenCalledWith(
      "documents.version",
      "web_read",
      expect.objectContaining({ ids: [12] }),
      undefined,
    );
  } finally {
    handle.dispose();
  }
});
