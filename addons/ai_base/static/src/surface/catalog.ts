/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { t } from "@erpforall/client";
import { translator } from "../surface-i18n.js";
import { Catalog, type ComponentApi } from "@a2ui/web_core/catalog";
import { MessageProcessor, STRICT_VALIDATION } from "@a2ui/web_core/processing";
import { z } from "zod";
import type { SurfaceArtifact } from "../surface.js";

export const catalogId = "urn:erpforall:assistant:1";
export const version = "1.0";
const id = z.string().regex(/^[A-Za-z][A-Za-z0-9_]{0,47}$/);
const key = z.string().max(128).regex(/^[a-z][a-z0-9_]{0,62}(\.[a-z][a-z0-9_]{0,62})*$/);
const label = z.string().min(1);
const bytes = new TextEncoder();
const plain = (max: number) => label.refine(s => s.trim().length > 0 && !/[<>\p{Cc}]/u.test(s.replaceAll("\n", "")) && bytes.encode(s).length <= max);
const panel = z.number().int().min(0).max(7);
const layout = z.object({children: z.array(id).min(1).max(63)}).strict();
const pages = layout.extend({labels: z.array(plain(160)).max(63)});
const literal = z.object({text: plain(1024)}).strict();
const report = z.object({panel, title: plain(160).optional()}).strict();
const schemas = {
  Column: layout, Row: layout, Grid: layout, Card: layout,
  Tabs: pages, Stepper: pages,
  Text: literal, Badge: literal, Alert: literal, Divider: z.object({}).strict(),
  Metric: report, Table: report, Chart: report.extend({variant: z.enum(["bar", "line"]).optional()}),
  Filter: z.object({field: z.string().regex(/^[a-z][a-z0-9_]{0,62}$/), panels: z.array(panel).min(1).max(8),
    kind: z.enum(["date", "choice"]), label: plain(160)}).strict(),
  ActionForm: z.object({name: key}).strict(),
  Addon: z.object({key, panel: panel.optional()}).strict(),
  Artifact: z.object({index: z.number().int().min(0).max(11)}).strict(),
};
type Kind = keyof typeof schemas;
export type SurfaceNode<K extends Kind = Kind> = {
  [T in K]: {id: string; component: T} & z.infer<typeof schemas[T]>
}[K];
const catalog = new Catalog<ComponentApi>(catalogId, version,
  Object.entries(schemas).map(([name, schema]) => ({name, schema})));
// A2UI 0.18 infers child references from Zod 3 internals. Declare the edges
// explicitly so its topology checks still apply to our Zod 4 schemas.
for (const [name, schema] of Object.entries(schemas)) {
  if ("children" in schema.shape) {
    catalog.componentRefMap[name] = {singleRefs: new Set(), listRefs: new Set(["children"])};
  }
}

type Renderer = (panel: Readonly<Record<string, unknown>> | undefined) => HTMLElement;
const extensions = new Map<string, Renderer>();
/** An installed addon registers a read-only visualization from its own browser entry. */
export function registerSurfaceComponent(name: string, render: Renderer): void {
  if (!key.safeParse(name).success || !name.includes(".") || typeof render !== "function") {
    throw new Error(t("An assistant component needs a qualified addon key and a renderer."));
  }
  if (extensions.has(name)) throw new Error(t("Duplicate assistant component."));
  if (extensions.size === 64) throw new Error(t("The assistant supports at most 64 addon components."));
  extensions.set(name, render);
}
export function surfaceComponentKeys(): string[] { return [...extensions.keys()].sort(); }
export function addonRenderer(name: string): Renderer {
  const render = extensions.get(name);
  if (!render) throw new Error(t("This assistant component is unavailable. Check the installed addons."));
  return render;
}

const definition = z.object({surface: z.object({
  version: z.literal(version), catalogId: z.literal(catalogId),
  components: z.array(z.object({id, component: label}).passthrough()).min(1).max(64),
  panels: z.array(z.object({
    title: label, model: key, domain: z.array(z.unknown()), groupby: z.array(label),
    aggregates: z.array(label).min(1), order: z.string(), limit: z.number().int().positive(),
    visualization: z.enum(["bar", "line", "table"]).optional(),
  }).strict()).max(8),
}).strict()}).strict();

/** Each answer owns one private processor. Only ERP can supply data or replace the layout. */
export function createLayout(artifact: SurfaceArtifact) {
  const processor = new MessageProcessor([catalog], undefined, {
    // A2UI counts edges, while ERP's eight levels include the root.
    version, validationConfig: {...STRICT_VALIDATION, targetVersion: version, maxDepth: 7},
  });
  try {
    if (bytes.encode(artifact.definition).length > 32768) throw new Error("Oversized surface.");
    const parsed: unknown = JSON.parse(artifact.definition);
    if (!definition.validate(parsed)) throw new Error("Invalid surface definition.");
    const {surface} = parsed;
    const {panels, components} = surface;
    if (components.some(node => Object.keys(node).some(k => k.startsWith("@") ||
      ["metadata", "catalogId", "accessibility", "checks"].includes(k)))) {
      throw new Error("Unsupported metadata.");
    }
    const surfaceId = artifact.surfaceId ?? "assistant";
    processor.processMessages({version, createSurface: {
      surfaceId, catalogId, components, sendDataModel: false, dataModel: {panels, data: artifact.data},
    }});
    const model = processor.getSurface(surfaceId)!;
    const nodes = new Map<string, SurfaceNode>();
    const used = new Set<string>(), referenced = new Set<number>();
    for (const item of model.componentsModel.values) {
      const node = item.componentTree as SurfaceNode;
      if ("children" in node) for (const child of node.children) {
        if (used.has(child)) throw new Error("Shared component reference.");
        used.add(child);
      }
      if ("labels" in node && node.labels.length !== node.children.length) throw new Error("Missing page label.");
      if ("panel" in node && node.panel !== undefined) {
        const target = panels[node.panel];
        if (!target) throw new Error("Missing panel.");
        if (node.component === "Metric" && target.groupby.length) throw new Error("Grouped metric.");
        referenced.add(node.panel);
      }
      if (node.component === "Filter" && (new Set(node.panels).size !== node.panels.length ||
        node.panels.some(i => !panels[i] || (node.kind === "choice" && !panels[i]?.groupby.includes(node.field))))) {
        throw new Error("Invalid filter target.");
      }
      if (node.component === "Artifact" && !artifact.artifacts?.[node.index]) throw new Error("Missing artifact.");
      if (node.component === "Addon") addonRenderer(node.key);
      nodes.set(node.id, node);
    }
    if (referenced.size !== panels.length) throw new Error("Unreferenced report.");
    function checkData(data: SurfaceArtifact["data"]) {
      if (data.length !== panels.length || panels.some((spec, i) => {
        const value = data[i];
        return !value || value["source_model"] !== spec.model || !Array.isArray(value["source_domain"]) || !Array.isArray(value["records"]);
      })) throw new Error(t("This report is missing its authorized ERP source."));
    }
    checkData(artifact.data);
    return {
      surface, nodes, lang: artifact.lang, t: translator(artifact.lang),
      data: () => model.dataModel.get<SurfaceArtifact["data"]>("/data"),
      refresh(data: SurfaceArtifact["data"]) {
        checkData(data);
        processor.processMessages({version, updateDataModel: {surfaceId, path: "/data", value: data}});
      },
      dispose: () => processor.dispose(),
    };
  } catch {
    processor.dispose();
    // Validation details may contain user data or untrusted text. Never echo the wire payload.
    throw new Error(t("Invalid or unsupported assistant surface. Check the layout, ERP sources and installed addons."));
  }
}
export type Layout = ReturnType<typeof createLayout>;
