/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import type { ClientActionEnvironment, SystrayEnvironment } from "@erpforall/client";
import type { AssistantSession } from "./assistant-session.js";
import { renderCanvasCard } from "./canvas/canvas-stage.js";
import { orderDrill } from "./company-sales.js";
import { renderSurface, type SurfaceHost } from "./surface.js";
import type { SurfaceAnswer } from "./surface-wire.js";

/** Dock and Studio use the active shell's navigation and the same conversation. */
export function assistantViews(env: ClientActionEnvironment | SystrayEnvironment, chat: AssistantSession,
  company: number, token: string) {
  const drill = orderDrill(env);
  const {open, run, openAction} = env;
  const openDraft = "openDraft" in env ? env.openDraft : undefined;
  const save: SurfaceHost["save"] = run && openDraft
    ? (name, definition) => run(() => openDraft("ai_base.insight_action", {name,definition}))
    : run && openAction ? (name, definition) => run(() => openAction({
      xmlId:"ai_base.insight_action", viewMode:"form", domain:[],
      context:{default_name:name,default_definition:definition},
    })) : undefined;
  const openSource: SurfaceHost["openSource"] = open && run
    ? (name, model, domain) => run(() => open({
      type:"ir.actions.act_window", name, res_model:model, domain,
      views:[[false,"list"],[false,"form"]], target:"current",
    }, {sourceCompanyId:company})) : undefined;
  function mount(answer: SurfaceAnswer, close?: HTMLButtonElement) {
    return renderSurface(answer, {
      company, token, rpc:env.rpc, chat, sessionId:chat.conversationId, requestId:answer.surfaceId,
      open, run, save, openSource, close,
      renderArtifact:raw => renderCanvasCard(raw, {drill, onOpenSource:openSource}),
    });
  }
  // Move the live view to the latest reply on revision. Do not accumulate a new
  // report, set of subscriptions or copy of the form for each follow-up.
  const inline = new WeakMap<SurfaceAnswer, HTMLElement>();
  function inChat(answer: SurfaceAnswer) {
    const previous = inline.get(answer);
    if (previous?.hasChildNodes()) return previous;
    const node = mount(answer);
    inline.set(answer, node);
    return node;
  }
  return {drill, save, openSource, mount, inChat};
}
