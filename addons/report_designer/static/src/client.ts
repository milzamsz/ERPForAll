/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { registerClientAction, registerPrintLayouts } from "@erpforall/client";
import { reports, receipt } from "./store.js";
import { Studio } from "./studio.js";

registerClientAction("report_designer.studio", { create: (env) => new Studio(env).mount() });
registerPrintLayouts({ source: "report.design", reports, receipt });
