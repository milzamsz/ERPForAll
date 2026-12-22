/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { t } from "@erpforall/client";
import { z } from "zod";
import "./surface-i18n.js";
import { object } from "./surface-data.js";
import { catalogId, version } from "./surface/catalog.js";
import { updateSurface, validateSurface, type SurfaceArtifact } from "./surface.js";

export type SurfaceAnswer = SurfaceArtifact & {canvas_type: "surface"; surfaceId: string; revisable: boolean};
const answers = new WeakSet<SurfaceAnswer>();
const id = z.string().regex(/^[a-zA-Z][a-zA-Z0-9_]{0,47}$/);
const view = z.object({
  together:z.boolean().optional(),
  selected:z.array(z.tuple([id,id])).max(64),
  charts:z.array(z.tuple([id,z.enum(["line","bar","table"])])).max(64),
}).strict();

// Only the UI field of a negotiated HTTP turn can create a live answer. A pasted
// code block, an old Canvas payload or a restored tab cannot mint a form.
export function isSurface(value: unknown): value is SurfaceAnswer {
  return typeof value === "object" && value !== null && answers.has(value as SurfaceAnswer);
}

export function surfaceAnswer(raw: unknown, request: string, previous?: SurfaceAnswer, savedView?: unknown): SurfaceAnswer {
  const message = object(raw), create = object(message["createSurface"]);
  const model = object(create["dataModel"]), data = model["data"], artifacts = model["artifacts"];
  const title = model["title"], lang = model["lang"];
  if (message["version"] !== version || create["catalogId"] !== catalogId || create["surfaceId"] !== request ||
      create["sendDataModel"] !== false || typeof title !== "string" || !title.trim() ||
      (lang !== undefined && lang !== "id_ID" && lang !== "en_US") ||
      !Array.isArray(data) || !Array.isArray(artifacts) || artifacts.length > 12) {
    throw new Error(t("Invalid assistant surface receipt."));
  }
  const prefill = Object.fromEntries(Object.entries(object(model["prefill"])).map(([key, val]) => [key, object(val)]));
  const components = create["components"];
  const revisable = Array.isArray(components) && components.every(node =>
    !["ActionForm","Artifact"].includes(String(object(node)["component"])));
  const answer: SurfaceAnswer = {
    canvas_type:"surface", title, lang, revisable, surfaceId:request, revision:(previous?.revision ?? 0) + 1,
    definition:JSON.stringify({surface:{version,catalogId,components,panels:model["panels"]}}),
    data:data.map(object), artifacts, prefill,
    view:revisable && data.length && savedView !== null
      ? view.parse(savedView ?? {selected:[],charts:[]}) : undefined,
  };
  if (previous && (!previous.revisable || !revisable)) throw new Error(t("Cannot replace an interactive workflow."));
  if (previous) { updateSurface(previous, answer); return previous; }
  validateSurface(answer);
  answers.add(answer);
  return answer;
}
