/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import type { LayoutPrint, ReceiptDecorator, RpcClient } from "@erpforall/client";
import { fieldKey, modelKey, parseLayout, receiptFields, thermal, validate, type Doc, type Row } from "./layout.js";
import { decorateReceipt, preview } from "./render.js";

export interface Revision {
  id: number;
  name: string;
  target: string;
  series: string;
  revision: number;
  state: "draft" | "published" | "retired";
  create_date?: string;
}
export interface Field {
  key: string;
  label: string;
  type: string;
  relation?: string;
}
const storage = "report.design";
const context = (company: number) => ({ allowed_company_ids: [company] });
const metadata = ["id", "name", "target", "series", "revision", "state", "create_date"];
const rows = (raw: unknown): Row[] => {
  if (!Array.isArray(raw) || raw.some((x) => !x || typeof x !== "object")) throw new Error("Invalid record list.");
  return raw as Row[];
};
export const key = (r: Pick<Revision, "target" | "series">) => r.target + "/" + r.series;

export function latest(records: Revision[], published = false): Revision[] {
  const byKey = new Map<string, Revision>();
  for (const r of records) {
    if (published && r.state === "draft") continue;
    const old = byKey.get(key(r));
    if (!old || old.revision < r.revision) byKey.set(key(r), r);
  }
  return [...byKey.values()].filter((r) => !published || r.state === "published");
}

export class LayoutStore {
  constructor(
    private rpc: RpcClient,
    readonly company: number,
  ) {
    if (!Number.isSafeInteger(company) || company < 1) throw new Error("Select a company.");
  }
  async list(target?: string): Promise<Revision[]> {
    const domain: unknown[] = [
      ["company_id", "=", this.company],
      ["target", "!=", "ir.actions.report"],
    ];
    if (target) {
      // The server knows which modules are active, even for a shared web bundle.
      const published = rows(
        await this.rpc.call(
          "report.job",
          "erp_print_layouts",
          {
            res_model: target,
            context: context(this.company),
          },
          { background: true },
        ),
      ) as unknown as Revision[];
      if (
        published.some(
          (r) =>
            r.target !== target ||
            r.state !== "published" ||
            !Number.isSafeInteger(r.id) ||
            r.id < 1 ||
            !Number.isSafeInteger(r.revision) ||
            typeof r.name !== "string" ||
            typeof r.series !== "string",
        )
      )
        throw new Error("Invalid print catalogue.");
      return published;
    }
    const result: Revision[] = [];
    let cursor = 0;
    for (;;) {
      const batch = rows(
        await this.rpc.call(
          storage,
          "search_read",
          {
            domain: cursor ? [...domain, ["id", "<", cursor]] : domain,
            fields: metadata,
            order: "id desc",
            limit: 200,
            context: context(this.company),
          },
          { background: true },
        ),
      ) as unknown as Revision[];
      if (
        batch.some(
          (r) =>
            !Number.isSafeInteger(r.id) ||
            !Number.isSafeInteger(r.revision) ||
            !modelKey.test(r.target) ||
            typeof r.name !== "string" ||
            typeof r.series !== "string" ||
            r.id < 1 ||
            (cursor && r.id >= cursor),
        )
      )
        throw new Error("Invalid revision list.");
      result.push(...batch);
      if (batch.length < 200) return result;
      if (result.length >= 10000) throw new Error("Layout revision limit reached. Narrow the selection.");
      cursor = batch.at(-1)!.id;
    }
  }
  async open(version: Revision): Promise<Doc> {
    const [r] = rows(
      await this.rpc.call(storage, "read", {
        ids: [version.id],
        fields: [...metadata, "layout", "company_id"],
        context: context(this.company),
      }),
    );
    const owner = r?.["company_id"];
    if (
      !r ||
      r["series"] !== version.series ||
      r["target"] !== version.target ||
      r["revision"] !== version.revision ||
      (Array.isArray(owner) ? owner[0] : owner) !== this.company ||
      typeof r["layout"] !== "string"
    )
      throw new Error("The selected revision is unavailable.");
    const layout = parseLayout(r["layout"]);
    if (thermal(layout) !== (version.target === "pos.receipt") || (thermal(layout) && layout.paper !== version.series))
      throw new Error("Incorrect paper for this layout.");
    return { name: version.name, target: version.target, series: version.series, revision: version.revision, layout };
  }
  async withdraw(doc: Doc): Promise<Doc> {
    // Even readers without design privileges can read withdrawal markers. Never
    // copy the editor's private draft into one of them.
    const live = (await this.list(doc.target)).find((r) => key(r) === key(doc));
    if (!live) throw new Error("This layout is no longer published.");
    const withdrawn = await this.open(live);
    withdrawn.revision = doc.revision;
    await this.append(withdrawn, "retired");
    return withdrawn;
  }
  async save(doc: Doc, state: "draft" | "published"): Promise<void> {
    return this.append(doc, state);
  }
  private async append(doc: Doc, state: Revision["state"]): Promise<void> {
    validate(doc.layout);
    if (!doc.name.trim() || doc.name.length > 120 || !modelKey.test(doc.target))
      throw new Error("Enter a layout name and a valid model.");
    const revision = doc.revision + 1;
    const result = await this.rpc.call(
      storage,
      "create",
      {
        vals_list: [
          {
            name: doc.name.trim(),
            series: doc.series,
            target: doc.target,
            company_id: this.company,
            layout: JSON.stringify(doc.layout),
            revision,
            state,
          },
        ],
        context: context(this.company),
      },
      { write: true },
    );
    if (!Array.isArray(result) || result.length !== 1 || !Number.isSafeInteger(result[0]))
      throw new Error("Check revision history before saving again.");
    doc.revision = revision;
  }
  async fields(model: string): Promise<Field[]> {
    if (model === "pos.receipt")
      return receiptFields.map((key) => ({ key, label: key.replace(/([A-Z])/g, " $1"), type: "char" }));
    if (!modelKey.test(model)) throw new Error("Invalid model name.");
    const raw = await this.rpc.call(
      model,
      "fields_get",
      { attributes: ["string", "type", "relation"], context: context(this.company) },
      { background: true },
    );
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) throw new Error("Field metadata unavailable.");
    const result: Field[] = [];
    for (const [key, v] of Object.entries(raw as Record<string, Row>)) {
      const type = v["type"],
        relation = v["relation"];
      if (!fieldKey.test(key) || typeof type !== "string" || ["binary", "html", "json", "many2many"].includes(type))
        continue;
      result.push({
        key,
        label: String(v["string"] ?? key),
        type,
        relation: typeof relation === "string" ? relation : undefined,
      });
    }
    return result.sort((a, b) => a.label.localeCompare(b.label));
  }
  async candidates(model: string, query: string): Promise<Row[]> {
    return rows(
      await this.rpc.call(model, "web_name_search", {
        name: query,
        specification: { display_name: {} },
        limit: 20,
        context: context(this.company),
      }),
    );
  }
  private async read(model: string, ids: readonly number[], fields: string[]): Promise<Row[]> {
    if (!modelKey.test(model) || ids.some((id) => !Number.isSafeInteger(id) || id < 1))
      throw new Error("Invalid print selection.");
    const found = new Map<number, Row>();
    for (let i = 0; i < ids.length; i += 200) {
      const chunk = ids.slice(i, i + 200);
      const data = rows(
        await this.rpc.call(model, "read", {
          ids: chunk,
          fields: [...new Set(["id", ...fields])],
          context: context(this.company),
        }),
      );
      for (const r of data) found.set(Number(r["id"]), r);
    }
    return ids.map((id) => {
      const r = found.get(id);
      if (!r || fields.some((f) => !Object.hasOwn(r, f)))
        throw new Error("A selected record or field is unavailable. Nothing was printed.");
      return r;
    });
  }
  async records(doc: Doc, ids: readonly number[]): Promise<Row[]> {
    if (ids.length > 100 || !ids.length || doc.target === "pos.receipt")
      throw new Error("Select 1–100 report records.");
    const blocks = doc.layout.blocks.filter((b) => !b.hidden);
    const names = Array.from(new Set(blocks.flatMap((b) => [b.field, b.when]).filter(Boolean)));
    const fields = await this.fields(doc.target);
    const table = blocks.find((b) => b.type === "table");
    for (const n of names) {
      const f = fields.find((x) => x.key === n);
      if (!f || (f.type === "one2many" && n !== table?.field))
        throw new Error("Choose a readable field instead of " + n + ".");
    }
    const data = await this.read(doc.target, ids, names);
    if (table) {
      const field = fields.find((f) => f.key === table.field);
      if (!field?.relation || field.type !== "one2many") throw new Error("Choose a one-to-many field for the table.");
      const detailIds = data.map((row) => {
        const v = row[table.field];
        if (!Array.isArray(v) || v.some((id) => !Number.isSafeInteger(id)))
          throw new Error("Invalid detail row selection.");
        return v as number[];
      });
      const lines = [...new Set(detailIds.flat())];
      if (lines.length > 3000) throw new Error("Select fewer records to print at most 3,000 detail rows.");
      const allowed = await this.fields(field.relation);
      const columns = table.columns.map((c) => c.field);
      if (columns.some((n) => !allowed.some((f) => f.key === n && f.type !== "one2many")))
        throw new Error("Choose readable table columns.");
      const details = new Map((await this.read(field.relation, lines, columns)).map((r) => [r["id"], r]));
      data.forEach((r, i) => {
        r[table.field] = detailIds[i]!.map((id) => details.get(id));
      });
    }
    return data;
  }
}
export async function reports(rpc: RpcClient, company: number, model: string, locale: string): Promise<LayoutPrint[]> {
  if (model === "pos.receipt") return [];
  const store = new LayoutStore(rpc, company);
  const published = await store.list(model);
  return published.map((r) => ({
    report: "report_designer." + r.id,
    name: r.name,
    async render(ids) {
      const current = (await store.list(model)).find((item) => key(item) === key(r));
      if (!current) throw new Error("The designer has withdrawn this layout.");
      const doc = await store.open(current);
      preview(doc.name, doc.layout, await store.records(doc, ids), locale);
    },
  }));
}
export async function receipt(rpc: RpcClient, company: number, locale: string): Promise<ReceiptDecorator | undefined> {
  const store = new LayoutStore(rpc, company);
  const published = await store.list("pos.receipt");
  if (!published.length) return undefined;
  const designs = await Promise.all(published.map((r) => store.open(r)));
  return (paper, width, data) => {
    const doc = designs.find((d) => Number(d.layout.paper) === width);
    if (doc) {
      try {
        decorateReceipt(doc.layout, paper, data, locale);
      } catch {
        paper.dataset["layoutFallback"] = "true";
      } // Never lose the native receipt to a failed decoration.
    }
  };
}
