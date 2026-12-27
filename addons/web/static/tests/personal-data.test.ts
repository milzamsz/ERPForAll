/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { describe, expect, test, vi } from "vitest";
import { bindFilters, DashboardStore, effectiveDomain, readBoard, type Board, type FilterField } from "../src/client/personal-data.js";
import { RpcClient } from "../src/client/transport.js";
import { SearchModel } from "../src/client/search/search-model.js";

const period = { key: "period", value: "2026-02-01", end: "2026-02-28" };
const order: FilterField = { name: "date_order", kind: "date", relation: null, label: "Order" };
const invoice: FilterField = { name: "invoice_date", kind: "datetime", relation: null, label: "Invoice" };
const jakarta = ["branch", "=", "Jakarta"];
const original = [["date_order", ">=", "2026-01-01"], ["date_order", "<", "2026-02-01"], jakarta];
const february = [["date_order", ">=", "2026-02-01"], ["date_order", "<", "2026-03-01"]];
const { bound } = bindFilters([period], [order], undefined, "Asia/Jakarta");

describe("personal dashboard filters", () => {
  test("automatically replaces a whole user date range and restores it when removed", () => {
    const local = structuredClone(original);
    expect(effectiveDomain(local, bound, vi.fn())).toEqual([jakarta, ...february]);
    expect(effectiveDomain(local, [], vi.fn())).toEqual(original);
    expect(local).toEqual(original);
    const search = new SearchModel({ model: "test.note", fields: new Map(), viewFields: [], userId: 1, companyId: 1, initialDomain: original });
    search.userFilter = facets => effectiveDomain(facets, bound, vi.fn());
    expect(search.getDomain()).toEqual([...original, ...february]);
  });
  test("combine and ignore are scoped to one card", () => {
    const combine = bindFilters([period], [order], { period: { mode: "and", field: order.name } }, "UTC");
    const ignore = bindFilters([period], [order], { period: { mode: "ignore", field: "" } }, "UTC");
    expect(effectiveDomain(original, combine.bound, vi.fn())).toEqual([...original, ...february]);
    expect(ignore.bound).toEqual([]);
    expect(bindFilters([period], [], undefined, "UTC").labels[0]).toContain("not applicable");
  });
  test("ambiguous dates require mapping and apply local calendar boundaries before UTC conversion", () => {
    expect(bindFilters([period], [order, invoice], undefined, "UTC").bound).toHaveLength(0);
    const rule = { period: { field: invoice.name, mode: "replace" as const } };
    const explicit = bindFilters([period], [order, invoice], rule, "Asia/Jakarta");
    expect(explicit.bound[0]?.terms).toEqual([["invoice_date", ">=", "2026-01-31 17:00:00"], ["invoice_date", "<", "2026-02-28 17:00:00"]]);
    expect(() => bindFilters([{ ...period, value: "2026-02-30" }], [order], undefined, "UTC")).toThrow();
  });
  test("an indivisible mixed OR or NOT is kept, including independent local constraints", () => {
    const conflict = vi.fn(), mixed = ["|", "&", original[0], original[1], jakarta];
    expect(effectiveDomain(mixed, bound, conflict)).toEqual(mixed);
    expect(effectiveDomain(["!", ...mixed], bound, conflict)).toEqual(["!", ...mixed]);
    expect(conflict).toHaveBeenCalledTimes(2);
    expect(effectiveDomain(["&", "|", original[0], original[1], jakarta], bound, conflict)).toEqual([jakarta, ...february]);
    expect(() => effectiveDomain(["|", jakarta], bound, conflict)).toThrow();
  });
  test("matching a relation requires the same related model and a positive id", () => {
    const source: FilterField = { name: "branch_id", kind: "many2one", relation: "test.branch", label: "Branch" };
    const filter = { key: "branch_id", value: "4", source };
    expect(bindFilters([filter], [{ ...source, relation: "test.other" }], undefined, "UTC").bound).toEqual([]);
    expect(bindFilters([filter], [source], undefined, "UTC").bound[0]?.terms).toEqual([["branch_id", "=", 4]]);
    expect(() => bindFilters([{ ...filter, value: "-3" }], [source], undefined, "UTC")).toThrow();
  });
});

test("retry uses one submission identity and rejects foreign or duplicate card state", async () => {
  const board: Board = { revision: 1, cards: [{ id: "a", title: "Notes", width: 6, height: 5, model: "test.note", route: { action: "20", view_type: "list" } }] };
  const rpc = new RpcClient(vi.fn(), vi.fn());
  const call = vi.spyOn(rpc, "call").mockRejectedValueOnce(new Error("connection lost")).mockResolvedValue({ ...board, revision: 2 });
  const store = new DashboardStore(rpc, {});
  await expect(store.save(board)).rejects.toThrow("connection lost");
  await store.save(board);
  expect(call.mock.calls[0]?.[3]?.idempotencyKey).toBeTruthy();
  expect(call.mock.calls[0]?.[3]).toEqual(call.mock.calls[1]?.[3]);
  await store.save({ ...board, revision: 2 });
  expect(call.mock.calls[2]?.[3]?.idempotencyKey).not.toBe(call.mock.calls[0]?.[3]?.idempotencyKey);
  expect(() => readBoard({ ...board, cards: [...board.cards, ...board.cards] })).toThrow();
  expect(() => readBoard({ ...board, cards: [{ ...board.cards[0], route: { action: "10", cids: ["1"] } }] })).toThrow();
});
