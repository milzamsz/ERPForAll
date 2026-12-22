/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { afterEach, expect, test, vi } from "vitest";
import type { ClientActionEnvironment } from "@erpforall/client";
import { setClientLanguage } from "../../../web/static/src/client/translate.js";
import { assistantChat, assistantCommands } from "../src/assistant-chat.js";
import { createCanvasStage } from "../src/canvas/canvas-stage.js";
import { sessionPanel } from "../src/session-panel.js";
import { workspace } from "../src/workspace.js";

const history = {turns:4, bytes:4096, message_bytes:2048};
afterEach(() => { document.body.replaceChildren(); setClientLanguage("en_US"); });

test("the dock, controls and suggestions follow the client language without changing a reply", async () => {
  setClientLanguage("id_ID");
  const request = vi.fn<typeof fetch>()
    .mockResolvedValueOnce(Response.json({available:true,history}))
    .mockResolvedValueOnce(Response.json({text:"New chat"}));
  const chat = assistantChat({csrfToken:"fixture", context:{allowed_company_ids:[7]}, screenModel:()=>"stock.picking"}, request);
  document.body.append(chat.node);
  try {
    await vi.waitFor(() => expect(chat.node.hidden).toBe(false));
    assistantCommands({searchValue:"Asisten"})[0]!.action!();
    expect(chat.node.getAttribute("aria-label")).toBe("Asisten AI");
    expect(document.querySelector(".ai-chat-topics summary")?.textContent).toBe("Persediaan");
    const input = document.querySelector("textarea")!;
    expect(input.getAttribute("aria-label")).toBe("Pesan untuk Asisten AI");
    input.value = "Contoh"; input.form!.requestSubmit();
    await vi.waitFor(() => expect(document.querySelector(".ai-chat-answer .ai-message-tool")?.textContent).toBe("Salin jawaban"));
    expect(document.querySelector(".ai-chat-answer .ai-reply-prose")?.textContent).toContain("New chat");
  } finally { chat.dispose(); }
});

test("workspace and Canvas choose Indonesian on mount and fall back to English for another language", async () => {
  for (const [lang, heading, draft, format] of [
    ["id_ID", "Percakapan", "Buat grafik penjualan bulanan", "Pilih format"],
    ["fr_FR", "Conversation", "Chart monthly sales", "Choose a format"],
  ] as const) {
    setClientLanguage(lang);
    const host = document.createElement("main");
    document.body.append(host);
    const view = await workspace({host, currentCompanyId:7, userId:lang === "id_ID" ? 991 : 992, rpc:{}, csrfToken:"fixture",
      action:{params:{company_id:7,history,sources:[]}},run:vi.fn()} as unknown as ClientActionEnvironment);
    try {
      expect(host.querySelector(".ai-workspace-conversation > header h2")?.textContent).toBe(heading);
      expect(host.querySelector(".canvas-blank-state h3")?.textContent).toBe(format);
      host.querySelector<HTMLButtonElement>(".canvas-suggestion-chip")!.click();
      expect(host.querySelector("textarea")?.value).toContain(draft);
    } finally { view.dispose(); host.remove(); }
  }
});

test("session titles and artifact names remain data even if they resemble translation keys", async () => {
  setClientLanguage("id_ID");
  const panel = sessionPanel({rpc:{call: vi.fn().mockResolvedValue([
    {id:4,title:"New chat",state:"open",last_event_at:"2026-04-21T12:00:00Z",anchor:null},
  ])}});
  const canvas = createCanvasStage();
  try {
    await vi.waitFor(() => expect(panel.node.querySelector(".ai-session-title")?.getAttribute("aria-label")).toBe("Lanjutkan New chat"));
    expect(panel.node.querySelector(".ai-session-time")?.textContent).toContain("21 Apr");
    canvas.renderArtifact({canvas_type:"chart",title:"History",data:{series:[{label:"Contoh",value:1}]}});
    expect(canvas.node.querySelector(".studio-format")?.textContent).toBe("Grafik");
    expect(canvas.node.querySelector(".canvas-card-title")?.textContent).toBe("History");
    expect(canvas.node.querySelector(".canvas-card-btn-close")?.getAttribute("aria-label")).toBe("Tutup History");
  } finally { canvas.dispose(); panel.dispose(); }
});
