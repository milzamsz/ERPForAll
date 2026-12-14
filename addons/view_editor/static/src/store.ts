/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import type { RpcClient } from "@erpforall/client";
import type { Changes, Entry, Layout, Revision, Source, State } from "./layout.js";

const model = "view.editor.revision";
export class Store {
  constructor(
    private rpc: RpcClient,
    private company: number,
  ) {}
  private get context() {
    return { allowed_company_ids: [this.company] };
  }
  async list() {
    const data = (await this.rpc.call(model, "erp_editor_catalogue", { context: this.context })) as {
      company: number;
      views: Entry[];
    };
    if (data.company !== this.company || !Array.isArray(data.views))
      throw new Error("Cannot load views for this company.");
    return data.views;
  }
  async source(entry: Entry) {
    const data = (await this.rpc.call(model, "erp_editor_open", {
      view_id: entry.id,
      context: this.context,
    })) as Source;
    if (
      data.company !== this.company ||
      !data.digest ||
      !Array.isArray(data.nodes) ||
      !data.nodes[data.root] ||
      !Array.isArray(data.history)
    )
      throw new Error("Invalid view description.");
    return data;
  }
  async load(source: Source, revision?: Revision): Promise<Changes | null> {
    if (!revision || revision.state === "retired") return {};
    const [row] = (await this.rpc.call(model, "read", {
      ids: [revision.id],
      fields: ["revision", "layout"],
      context: this.context,
    })) as { revision: number; layout: string }[];
    if (!row || row.revision !== revision.revision) throw new Error("Revision unavailable.");
    const patch = JSON.parse(row.layout) as { digest: string; changes: Changes };
    if (patch.digest !== source.digest) return null;
    return patch.changes;
  }
  async save(entry: Entry, layout: Layout, state: State): Promise<Revision> {
    const revision = layout.revision + 1;
    const patch = { digest: layout.source.digest, changes: state === "retired" ? {} : layout.changes };
    const result = await this.rpc.call(
      model,
      "create",
      {
        vals_list: [
          {
            view_id: entry.id,
            name: entry.name,
            company_id: this.company,
            state,
            revision,
            layout: JSON.stringify(patch),
          },
        ],
        context: this.context,
      },
      { write: true },
    );
    if (!Array.isArray(result) || result.length !== 1 || !Number.isSafeInteger(result[0]))
      throw new Error("Reopen the view to verify the saved revision.");
    return { id: result[0] as number, revision, state };
  }
}
