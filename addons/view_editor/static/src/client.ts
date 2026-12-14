/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { registerClientAction } from "@erpforall/client";
import { Studio } from "./studio.js";

registerClientAction("view_editor.studio", { create: (env) => new Studio(env).mount() });
