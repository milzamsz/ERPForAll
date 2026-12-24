/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import type { ConditionLiteral, ConditionNode } from "../condition-tree.js";
import { parseDomainSource } from "../domain-editor-codec.js";
import { ClientError } from "../transport.js";

export const operatorLabels: Readonly<Record<string, string>> = {
  ilike: "contains", "not ilike": "does not contain", "=": "is equal to", "!=": "is not equal to",
  in: "is in", "not in": "is not in", ">": "greater than", "<": "less than",
  ">=": "greater or equal", "<=": "less or equal", set: "is set", unset: "is not set",
};
const equal = ["=", "!="], membership = ["in", "not in"], text = ["ilike", "not ilike"], presence = ["set", "unset"];

/** Both the form and URL restoration use the same per-kind choices. */
export function customOperators(kind: string): readonly string[] {
  switch (kind) {
    case "many2one": return [...membership, ...equal, ...text, ...presence];
    case "one2many": case "many2many": return [...membership, ...text, ...presence];
    case "char": case "text": return [...text, ...equal, ...membership, ...presence];
    case "integer": case "float": case "monetary": case "date": case "datetime":
      return [...equal, ">", "<", ">=", "<=", ...presence];
    case "selection": return [...equal, ...membership, ...presence];
    case "boolean": return equal;
    default: return [];
  }
}

export function isMembership(operator: string): boolean { return membership.includes(operator); }
export function picksRecords(kind: string, operator: string): boolean {
  return ["many2one", "one2many", "many2many"].includes(kind) && (isMembership(operator) || equal.includes(operator));
}

/** Render the form's already validated wire values as editable domain literals. */
export function domainPreview(value: unknown): string {
  if (Array.isArray(value)) return `[${value.map(domainPreview).join(", ")}]`;
  if (typeof value === "boolean") return value ? "True" : "False";
  return JSON.stringify(value);
}

function literal(value: ConditionLiteral): unknown {
  switch (value.kind) {
    case "none": return false;
    case "list": case "tuple": return value.items.map(literal);
    case "integer": {
      const number = Number(value.value);
      if (!Number.isSafeInteger(number)) throw new ClientError("validation", "Integer is out of range.");
      return number;
    }
    default: return value.value;
  }
}

/** Parse with the bounded authoring codec. Resolve each leaf against the current search metadata. */
export function customDomain(source: string, condition: (name: string, op: string, value: unknown) => unknown[]): unknown[] {
  const parsed = parseDomainSource(source);
  if (parsed.status !== "supported") throw new ClientError("validation", parsed.error.message);
  const domain: unknown[] = [];
  function append(node: ConditionNode): void {
    switch (node.kind) {
      case "and": case "or":
        if (!node.children.length) throw new ClientError("validation", "Enter at least one condition.");
        domain.push(...Array(node.children.length - 1).fill(node.kind === "and" ? "&" : "|"));
        node.children.forEach(append);
        break;
      case "not": domain.push("!"); append(node.child); break;
      case "condition": domain.push(condition(node.path, node.operator, literal(node.value))); break;
      default: throw new ClientError("validation", "Expected a field condition.");
    }
  }
  append(parsed.tree);
  return domain;
}
