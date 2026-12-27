/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { expect, it, vi } from "vitest";
import { openWorkspacePdf, type ClientActionEnvironment } from "@erpforall/client";
import { editor } from "../src/client.js";

vi.mock("@erpforall/client", async (original) => ({
  ...(await original<typeof import("@erpforall/client")>()),
  openWorkspacePdf: vi.fn(),
}));

it("keeps unsaved recipients in the draft and sends only after saving their ordered roles", async () => {
  const root = document.createElement("div"),
    jobs: Promise<void>[] = [];
  const rpc = {
    call: vi.fn(async (_model, _method, args) => {
      if (_method === "web_search_read") return { length: 0, records: [] };
      return null;
    }),
  };
  const open = vi.fn(),
    env = {
      host: root,
      action: { params: { request: 6 } },
      currentCompanyId: 2,
      editorLocale: { lang: "en" },
      rpc,
      run: (job: () => Promise<void>) => jobs.push(job()),
      open,
    } as unknown as ClientActionEnvironment;
  const handle = await editor(env);
  const button = (s: string) => [...root.querySelectorAll("button")].find((b) => b.textContent === s)!;
  button("Add recipient").click();
  for (const [label, value] of [
    ["Full name", "Nadia"],
    ["Email", "nadia@example.invalid"],
  ]) {
    const field = root.querySelector<HTMLInputElement>('input[aria-label="' + label + '"]')!;
    field.value = value!;
    field.dispatchEvent(new Event("input"));
  }
  expect(handle.edits?.dirty()).toBe(true);
  expect(root.querySelector(".sign-recipient-card label span")?.textContent).toBe("Full name");
  expect(root.querySelectorAll(".erp-button-primary")).toHaveLength(1);
  button("Send for signature").click();
  await Promise.all(jobs);
  expect(rpc.call.mock.calls.slice(-2).map((c) => c[1])).toEqual(["erp_set_recipients", "action_send"]);
  expect(rpc.call.mock.calls.at(-2)?.[2].recipients).toEqual([
    { name: "Nadia", email: "nadia@example.invalid", role: "signer", sequence: 1 },
  ]);
  expect(open).toHaveBeenCalledWith({
    type: "ir.actions.act_window", name: "Signing request", res_model: "sign.request", res_id: 6,
    views: [[false, "form"]], target: "current",
  });
  expect(handle.edits?.dirty()).toBe(false);
  handle.dispose();
});

it("removes a wrong PDF only after a confirmation, in every selected company", async () => {
  const root = document.createElement("div"),
    jobs: Promise<void>[] = [];
  let files = [
    { id: 21, name: "Contract.pdf", source_attachment_id: [31, "PDF"], fields: [] },
    { id: 22, name: "Internal margin.pdf", source_attachment_id: [32, "PDF"], fields: [] },
  ];
  const call = vi.fn(async (model: string, method: string, args: Record<string, unknown>, _options?: unknown) => {
    if (method === "erp_remove_document") files = files.filter((file) => file.id !== args["document_id"]);
    if (method !== "web_search_read") return null;
    const records = model === "sign.document" ? files : [];
    return { length: records.length, records };
  });
  const answers = ["cancel", "confirm"];
  const confirm = vi.fn((_options: { message: string }) => ({ result: Promise.resolve(answers.shift()) }));
  const env = {
    host: root,
    action: { params: { request: 6 } },
    currentCompanyId: 2,
    activeCompanyIds: [2, 3],
    editorLocale: { lang: "en" },
    rpc: { call, getFile: vi.fn().mockRejectedValue(new Error("No preview")) },
    messages: { dialogs: { confirm } },
    run: (job: () => Promise<void>) => { jobs.push(job()); },
  } as unknown as ClientActionEnvironment;
  const handle = await editor(env);
  const select = root.querySelector<HTMLSelectElement>('select[aria-label="PDF document"]')!;
  const remove = [...root.querySelectorAll("button")].find((item) => item.textContent === "Remove PDF")!;
  const removals = () => call.mock.calls.filter((entry) => entry[1] === "erp_remove_document");
  select.value = "22";
  select.dispatchEvent(new Event("change"));
  await jobs.at(-1);
  remove.click();
  await jobs.at(-1);
  expect(confirm.mock.calls[0]?.[0].message).toContain("Internal margin.pdf");
  expect(removals()).toHaveLength(0);
  remove.click();
  await jobs.at(-1);
  expect(removals()).toEqual([
    ["sign.request", "erp_remove_document", { ids: [6], context: { allowed_company_ids: [2, 3] }, document_id: 22 }, { write: true }],
  ]);
  expect([...select.options].map((option) => option.textContent)).toEqual(["Contract.pdf"]);
  // A request needs a PDF, so the last one stays.
  expect(remove.disabled).toBe(true);
  handle.dispose();
});

it("groups pasted spreadsheet recipients into independent requests and rejects malformed rows", async () => {
  const { batchFromRows } = await import("../src/batch.js");
  const rows =
    "Agreement A\tA\ta@example.invalid\tbuyer\t1\nAgreement A\tB\tb@example.invalid\tseller\t2\nAgreement B\tC\tc@example.invalid\tbuyer\t1";
  const items = batchFromRows(rows, 7);
  expect(items.map((r) => [r.name, r.recipients.length])).toEqual([
    ["Agreement A", 2],
    ["Agreement B", 1],
  ]);
  expect(() => batchFromRows("A\tB", 7)).toThrow("row 1");
  expect(() => batchFromRows(rows, 0)).toThrow("Validity");
});


it("retries the PDF preview, keeps page controls bounded, and adds fields to the selected page", async () => {
  const root = document.createElement("div");
  document.body.append(root);
  const draws = vi.fn(async (_page, canvas: HTMLCanvasElement) => {
    canvas.width = 500;
    canvas.height = 700;
  });
  const close = vi.fn(async () => {});
  vi.mocked(openWorkspacePdf).mockResolvedValue({
    pages: 2,
    size: async () => ({ width: 500, height: 700 }),
    draw: draws,
    picture: async () => new Blob(),
    close,
  });
  const canvas = { drawImage: vi.fn() };
  const canvasContext = vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(canvas as unknown as CanvasRenderingContext2D);
  const getFile = vi.fn()
    .mockRejectedValueOnce(new Error("Temporary PDF error"))
    .mockResolvedValue({ blob: { arrayBuffer: async () => new ArrayBuffer(0) } });
  const jobs: Promise<void>[] = [];
  const env = {
    host: root,
    action: { params: { template: 6 } },
    currentCompanyId: 2,
    editorLocale: { lang: "id_ID" },
    rpc: {
      call: vi.fn(async () => ({
        length: 1,
        records: [{ id: 22, name: "Order form.pdf", source_attachment_id: [31, "PDF"], fields: [] }],
      })),
      getFile,
    },
    run: (job: () => Promise<void>) => { jobs.push(job()); },
  } as unknown as ClientActionEnvironment;
  const handle = await editor(env);
  const controls = (label: string) => root.querySelector<HTMLButtonElement>('button[aria-label="' + label + '"]')!;
  const button = (label: string) => [...root.querySelectorAll("button")].find((item) => item.textContent === label)!;
  const addField = button("Tambah bidang");
  try {
    expect(root.querySelector(".sign-pdf-empty")?.textContent).toContain("Temporary PDF error");
    expect(addField.disabled).toBe(true);
    expect(root.querySelector("a[download]")?.getAttribute("href")).toBe("/erp/content/31");
    button("Ulangi pratinjau").click();
    await jobs.at(-1);
    expect(draws.mock.calls.at(-1)?.[0]).toBe(1);
    expect(controls("Halaman sebelumnya").disabled).toBe(true);
    controls("Halaman berikutnya").click();
    await jobs.at(-1);
    expect(root.querySelector(".sign-page-count")?.textContent).toBe("2 / 2");
    expect(controls("Halaman berikutnya").disabled).toBe(true);
    addField.click();
    await jobs.at(-1);
    expect(root.querySelectorAll(".sign-field-row[aria-pressed='true']")).toHaveLength(1);
    expect(handle.edits?.dirty()).toBe(true);
    controls("Halaman sebelumnya").click();
    await jobs.at(-1);
    expect(root.querySelectorAll(".sign-field-row")).toHaveLength(0);
  } finally {
    handle.dispose();
    root.remove();
    canvasContext.mockRestore();
  }
  expect(close).toHaveBeenCalledOnce();
});
