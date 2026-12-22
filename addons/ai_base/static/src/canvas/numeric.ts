/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { languageTag, t } from "@erpforall/client";

// ERP decimals travel as plain text. Only finite JS numbers can introduce an exponent.
function parts(value: unknown) {
  const numeric = typeof value === "number" && Number.isFinite(value);
  if (!numeric && typeof value !== "string") return undefined;
  const match = /^(-?)(\d+)(?:\.(\d+))?(?:e([+-]?\d+))?$/.exec(String(value));
  if (!match || (!numeric && match[4])) return undefined;
  const digits = match[2]! + (match[3] ?? "");
  const point = match[2]!.length + Number(match[4] ?? 0);
  const whole = point > 0 ? digits.slice(0, point).padEnd(point, "0").replace(/^0+(?=\d)/, "") : "0";
  const fraction = point < 0 ? "0".repeat(-point) + digits : digits.slice(point);
  return { negative: match[1] === "-" && /[1-9]/.test(digits), whole, fraction };
}

/** Scale is a display minimum. Keep all ERP digits and leave untyped text (including codes) alone. */
export function numberFormatter(lang: string): (value: unknown, format?: unknown, currency?: unknown) => string {
  const numbers = new Intl.NumberFormat(languageTag(lang));
  const separator = numbers.formatToParts(1.1).find(part => part.type === "decimal")!.value;
  const digits = numbers.resolvedOptions().numberingSystem === "latn" ? null
    : Array.from({length: 10}, (_, i) => numbers.format(i));
  return (value, format, currency) => {
    if (value == null || value === false) return "—";
    const spec = format as { kind?: unknown; scale?: unknown } | undefined;
    const typed = spec?.kind === "integer" || spec?.kind === "decimal" || spec?.kind === "float" || spec?.kind === "monetary";
    if (!typed && typeof value !== "number") return String(value);
    const scale = typed ? spec?.scale ?? 0 : 0;
    const amount = parts(value);
    if (!amount || typeof scale !== "number" || !Number.isInteger(scale) || scale < 0 || scale > 28) {
      throw new Error(t("Invalid report cell."));
    }
    const integer = BigInt(amount.whole);
    const head = numbers.format(amount.negative ? (integer === 0n ? -0 : -integer) : integer);
    const tail = amount.fraction.padEnd(scale, "0");
    const text = tail ? head + separator + (digits ? tail.replace(/\d/g, d => digits[Number(d)]!) : tail) : head;
    const code = Array.isArray(currency) && currency.length === 2 && Number.isSafeInteger(currency[0]) && currency[0] > 0
      ? currency[1] : currency;
    return spec?.kind === "monetary" && typeof code === "string" && /^[A-Z]{3}$/.test(code) ? code + "\u00a0" + text : text;
  };
}

/** Compare unformatted values. Never coerce decimal strings to floating point for sorting. */
export function compareNumeric(a: unknown, b: unknown): number | undefined {
  const left = parts(a), right = parts(b);
  if (!left || !right) return undefined;
  if (left.negative !== right.negative) return left.negative ? -1 : 1;
  const width = Math.max(left.fraction.length, right.fraction.length);
  const x = left.whole + left.fraction.padEnd(width, "0");
  const y = right.whole + right.fraction.padEnd(width, "0");
  if (x === y) return 0;
  const less = x.length === y.length ? x < y : x.length < y.length;
  return less === left.negative ? 1 : -1;
}
