/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { expect, test } from "vitest";
import { setClientLanguage, t } from "../../addons/web/static/src/client/translate.js";
import "../../addons/web/static/src/client/period-grid-i18n.js";
import "../../addons/web/static/src/client/personal-i18n.js";
import "../../addons/ai_base/static/src/conversation-i18n.js";
import { ensurePosTranslations } from "../../addons/point_of_sale/static/src/i18n.js";

test("the dashboard, grid, assistant and POS share an Indonesian catalog without confusing changes in value with cash change", () => {
  ensurePosTranslations();
  setClientLanguage("id_ID");
  try {
    expect(t("Measure")).toBe("Ukuran");
    expect(t("Change")).toBe("Kembalian");
    expect(t("Difference")).toBe("Selisih");
  } finally {
    setClientLanguage("en_US");
  }
});
