/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { expect, test, vi } from "vitest";
import { applyOnchangeUpdate, RecordState } from "../src/client/record.js";
import { RpcClient } from "../src/client/transport.js";
import type { Field } from "../src/client/metadata.js";
const fields: Field[] = [{ name: "name", kind: "char", label: "Name", readonly: false, required: true, selection: null, relation: null, relationField: null }];
test("record defaults and onchange come from RPC and save uses actual values", async () => {
  const calls: { path: string; body: Record<string, unknown> }[] = [];
  const rpc = new RpcClient(async (path, init) => {
    const body = JSON.parse(String(init?.body)) as Record<string, unknown>;
    calls.push({ path: String(path), body });
    const value = String(path).endsWith("default_get") ? { name: "Server default" }
      : String(path).endsWith("onchange") ? { value: { name: "Normalized" } } : [{ id: 14, name: "Normalized" }];
    return new Response(JSON.stringify(value), { headers: { "Content-Type": "application/json" } });
  }, () => {});
  const state = new RecordState(rpc, "test.note", fields, {});
  await state.load();
  expect(state.values["name"]).toBe("Normalized");
  state.change("name", "Typed");
  await state.onchange("name");
  expect(state.dirty).toBe(true);
  await state.save();
  expect(state.id).toBe(14);
  expect(state.dirty).toBe(false);
  expect(calls.at(-1)?.body["vals"]).toEqual({ name: "Normalized" });
});
test("failed writes retain edits and block blind retry after ambiguous response", async () => {
  let writing = false;
  const rpc = new RpcClient(async () => {
    if (writing) throw new Error("Disconnected");
    return new Response('[{"id":5,"name":"Before"}]', { headers: { "Content-Type": "application/json" } });
  }, () => {});
  const state = new RecordState(rpc, "test.note", fields, {});
  await state.load(5); state.change("name", "After"); writing = true;
  await expect(state.save()).rejects.toMatchObject({ kind: "ambiguous" });
  expect(state.values["name"]).toBe("After"); expect(state.dirty).toBe(true);
  await expect(state.save()).rejects.toThrow("Reload the record before another write");
});

test("failed reload after an ambiguous create retains edits and blocks another create", async () => {
  let defaults = 0, writes = 0;
  const rpc = new RpcClient(async path => {
    if (String(path).endsWith("default_get")) {
      defaults++;
      if (defaults > 1) throw new Error("Reload unavailable");
      return new Response('{"name":"Draft"}', { headers: { "Content-Type": "application/json" } });
    }
    if (String(path).endsWith("onchange")) return new Response('{"value":{}}', { headers: { "Content-Type": "application/json" } });
    writes++;
    throw new Error("Create response lost");
  }, () => {});
  const state = new RecordState(rpc, "test.note", fields, {});
  await state.load(); state.change("name", "Entered name");
  await expect(state.save()).rejects.toMatchObject({ kind: "ambiguous" });
  await expect(state.load()).rejects.toMatchObject({ kind: "network" });
  expect(state.id).toBeUndefined();
  expect(state.values["name"]).toBe("Entered name");
  expect(state.dirty).toBe(true);
  await expect(state.save()).rejects.toMatchObject({ kind: "ambiguous" });
  expect(writes).toBe(1);
});

test("successful defaults do not resolve an ambiguous create outcome", async () => {
  let defaults = 0, writes = 0;
  const rpc = new RpcClient(async path => {
    if (String(path).endsWith("default_get")) {
      defaults++;
      return new Response(JSON.stringify({ name: defaults === 1 ? "Draft" : "Other default" }), { headers: { "Content-Type": "application/json" } });
    }
    if (String(path).endsWith("onchange")) return new Response('{"value":{}}', { headers: { "Content-Type": "application/json" } });
    writes++;
    throw new Error("Create response lost");
  }, () => {});
  const state = new RecordState(rpc, "test.note", fields, {});
  await state.load(); state.change("name", "Entered name");
  await expect(state.save()).rejects.toMatchObject({ kind: "ambiguous" });
  await expect(state.load()).rejects.toMatchObject({ kind: "ambiguous" });
  expect(state.values["name"]).toBe("Entered name");
  expect(state.dirty).toBe(true);
  await expect(state.save()).rejects.toMatchObject({ kind: "ambiguous" });
  expect(writes).toBe(1);
});

test("failed authoritative reload retains an existing record's ambiguous edits", async () => {
  let writing = false;
  const rpc = new RpcClient(async () => {
    if (writing) throw new Error("Disconnected");
    return new Response('[{"id":5,"name":"Before"}]', { headers: { "Content-Type": "application/json" } });
  }, () => {});
  const state = new RecordState(rpc, "test.note", fields, {});
  await state.load(5); state.change("name", "After"); writing = true;
  await expect(state.save()).rejects.toMatchObject({ kind: "ambiguous" });
  await expect(state.load()).rejects.toMatchObject({ kind: "ambiguous" });
  await expect(state.load(5)).rejects.toMatchObject({ kind: "network" });
  expect(state.id).toBe(5);
  expect(state.values["name"]).toBe("After");
  expect(state.dirty).toBe(true);
  await expect(state.save()).rejects.toMatchObject({ kind: "ambiguous" });
});

test("malformed successful save is ambiguous and cannot be replayed", async () => {
  let writes = 0;
  const rpc = new RpcClient(async path => new Response(JSON.stringify(String(path).endsWith("web_save") ? (++writes, [{ id: "invalid", name: "Changed" }]) : [{ id: 5, name: "Before" }]), { headers: { "Content-Type": "application/json" } }), () => {});
  const state = new RecordState(rpc, "test.note", fields, {});
  await state.load(5); state.change("name", "Changed");
  await expect(state.save()).rejects.toMatchObject({ kind: "ambiguous" });
  await expect(state.save()).rejects.toMatchObject({ kind: "ambiguous" });
  expect(writes).toBe(1); expect(state.values["name"]).toBe("Changed");
});

test("many2many onchange link diffs become projected choices and writable SET commands", async () => {
  const relation: Field = { name: "groups_id", kind: "many2many", label: "Groups", readonly: false, required: false, relation: "res.groups", relationField: null, selection: null };
  const requests: Record<string, unknown>[] = [];
  const rpc = new RpcClient(async (path, init) => {
    const args = JSON.parse(String(init?.body)) as Record<string, unknown>; requests.push(args);
    const value = String(path).endsWith("default_get") ? { groups_id: [] } : String(path).endsWith("onchange") ? { value: { groups_id: [[4, 8, { id: 8, display_name: "Operator" }]] } } : [{ id: 1, groups_id: [{ id: 8, display_name: "Operator" }] }];
    return new Response(JSON.stringify(value), { headers: { "Content-Type": "application/json" } });
  }, () => {});
  const state = new RecordState(rpc, "res.users", [relation], {}); await state.load();
  expect(state.values["groups_id"]).toEqual([{ id: 8, display_name: "Operator" }]); await state.save();
  expect(requests.at(-1)?.["vals"]).toEqual({ groups_id: [[6, 0, [8]]] });
});

const defaultGroups: Field = { name: "group_ids", kind: "many2many", label: "Groups", readonly: false, required: false, relation: "res.groups", relationField: null, selection: null };
test.each([
  { defaults: [[6, 0, [1, 2]]], expected: [1, 2] },
  { defaults: [[4, 1, 0], [4, 2, 0]], expected: [1, 2] },
  { defaults: [[6, 0, [1]], [5, 0, 0], [4, 2, 0]], expected: [2] },
  { defaults: [1, 2], expected: [1, 2] },
  { defaults: false, expected: [] },
])("new forms normalize relation defaults $defaults before onchange and save", async ({ defaults, expected }) => {
  const calls: { path: string; args: Record<string, unknown> }[] = [];
  // The first onchange answers every linked record with its row (LINK commands, as the server's
  // first call does) and leaves an emptied relation out.
  const ids: number[] = expected;
  const linked = ids.map(id => [4, id, { id, display_name: `Group ${id}` }]);
  const rpc = new RpcClient(async (path, init) => {
    calls.push({ path: String(path), args: JSON.parse(String(init?.body)) });
    const value = String(path).endsWith("default_get") ? { name: "New user", group_ids: defaults }
      : String(path).endsWith("onchange") ? { value: linked.length ? { group_ids: linked } : {} }
      : [{ id: 17, name: "New user", group_ids: expected }];
    return new Response(JSON.stringify(value));
  }, () => {});
  const state = new RecordState(rpc, "res.users", [...fields, defaultGroups], {});
  await state.load();
  // one entry per id with the row's fields, not the bare default ids plus the linked rows
  expect(state.values["group_ids"]).toEqual(ids.map(id => ({ id, display_name: `Group ${id}` })));
  expect(calls[1]?.args["values"]).toEqual({ name: "New user", group_ids: [[6, 0, expected]] });
  expect(state.dirty).toBe(false);
  await state.save();
  expect(calls[2]?.args["vals"]).toEqual({ name: "New user", group_ids: [[6, 0, expected]] });
  expect(state.id).toBe(17);
});
test("malformed relation defaults fail before onchange or create and retain the previous record", async () => {
  const calls: string[] = [];
  const rpc = new RpcClient(async path => {
    calls.push(String(path));
    return new Response(JSON.stringify(String(path).endsWith("default_get") ? { group_ids: [[6, 0, ["bad-id"]]] } : [{ id: 5, name: "Existing", group_ids: [] }]));
  }, () => {});
  const state = new RecordState(rpc, "res.users", [...fields, defaultGroups], {});
  await state.load(5);
  await expect(state.load()).rejects.toMatchObject({ kind: "server" });
  expect(state.id).toBe(5); expect(state.values["name"]).toBe("Existing");
  expect(calls).toHaveLength(2);
});

test("the first onchange of a new form replaces its one2many default lines instead of appending to them", async () => {
  // The first onchange answers the complete value (every line as a create), not a diff against
  // the defaults the client sent: a new tax form showed each default distribution line twice.
  const kind: Field = { name: "repartition_type", kind: "char", label: "Type", readonly: false, required: true, selection: null, relation: null, relationField: null };
  const subview = { model: "test.line", list: [kind], form: undefined, fields: new Map([[kind.name, kind]]) };
  const lineField: Field = { name: "line_ids", kind: "one2many", label: "Lines", readonly: false, required: false, selection: null, relation: "test.line", relationField: "parent_id", subview };
  const calls: { path: string; args: Record<string, unknown> }[] = [];
  const rpc = new RpcClient(async (path, init) => {
    calls.push({ path: String(path), args: JSON.parse(String(init?.body)) });
    const value = String(path).endsWith("default_get") ? { line_ids: [[0, 0, { repartition_type: "base" }], [0, 0, { repartition_type: "tax" }]] }
      : String(path).endsWith("onchange") ? { value: { line_ids: [[0, "virtual_1", { repartition_type: "base", sequence: 1 }], [0, "virtual_2", { repartition_type: "tax", sequence: 1 }]] } }
      : [{ id: 3, line_ids: [] }];
    return new Response(JSON.stringify(value));
  }, () => {});
  const state = new RecordState(rpc, "test.parent", [lineField], {});
  await state.load();
  // the unsaved default lines go out with their client keys, so later commands can name them
  expect(calls[1]?.args["values"]).toEqual({ line_ids: [[0, expect.stringMatching(/^line_/), { repartition_type: "base" }], [0, expect.stringMatching(/^line_/), { repartition_type: "tax" }]] });
  expect((state.values["line_ids"] as Record<string, unknown>[]).map(line => [line["repartition_type"], line["sequence"]])).toEqual([["base", 1], ["tax", 1]]);
  expect(state.dirty).toBe(false);
  await state.save();
  expect(calls[2]?.args["vals"]).toEqual({ line_ids: [[0, 0, { repartition_type: "base" }], [0, 0, { repartition_type: "tax" }]] });
});

function repartitionLines(): Field {
  const kind: Field = { name: "repartition_type", kind: "char", label: "Type", readonly: false, required: true, selection: null, relation: null, relationField: null };
  const sequence: Field = { name: "sequence", kind: "integer", label: "Sequence", readonly: false, required: false, selection: null, relation: null, relationField: null };
  const subview = { model: "test.line", list: [kind, sequence], form: undefined, fields: new Map([[kind.name, kind], [sequence.name, sequence]]) };
  return { name: "line_ids", kind: "one2many", label: "Lines", readonly: false, required: false, selection: null, relation: "test.line", relationField: "parent_id", subview };
}
const note: Field = { name: "note", kind: "char", label: "Note", readonly: false, required: false, selection: null, relation: null, relationField: null };

test("a first onchange that empties the default lines leaves none, instead of keeping the defaults", async () => {
  // The complete first answer leaves out an x2many without lines (no commands to send).
  const calls: { path: string; args: Record<string, unknown> }[] = [];
  const rpc = new RpcClient(async (path, init) => {
    calls.push({ path: String(path), args: JSON.parse(String(init?.body)) });
    const value = String(path).endsWith("default_get") ? { line_ids: [[0, 0, { repartition_type: "base" }], [0, 0, { repartition_type: "tax" }]] }
      : String(path).endsWith("onchange") ? { value: {} }
      : [{ id: 3, line_ids: [] }];
    return new Response(JSON.stringify(value));
  }, () => {});
  const state = new RecordState(rpc, "test.parent", [repartitionLines()], {});
  await state.load();
  expect(state.values["line_ids"]).toEqual([]);
  expect(state.dirty).toBe(false);
  await state.save();
  expect(calls[2]?.args["vals"]).toEqual({ line_ids: [] });
});

test("a later onchange removes and updates unsaved lines by their client keys, applied as a diff on the replaced lines", async () => {
  const calls: { path: string; args: Record<string, unknown> }[] = [];
  const rpc = new RpcClient(async (path, init) => {
    const args = JSON.parse(String(init?.body)) as Record<string, unknown>;
    calls.push({ path: String(path), args });
    let value: unknown;
    if (String(path).endsWith("default_get")) value = { line_ids: [[0, 0, { repartition_type: "base" }], [0, 0, { repartition_type: "tax" }]] };
    else if (String(path).endsWith("onchange") && (args["field_names"] as string[]).length === 0) value = { value: { line_ids: [[0, 0, { repartition_type: "base", sequence: 1 }], [0, 0, { repartition_type: "tax", sequence: 1 }]] } };
    else if (String(path).endsWith("onchange")) {
      // the server names the unsaved lines by the keys the client sent with them
      const [first, second] = (args["values"] as Record<string, unknown[][]>)["line_ids"]!.map(command => command[1]);
      value = { value: { line_ids: [[2, first, 0], [1, second, { sequence: 5 }], [0, 0, { repartition_type: "tax", sequence: 6 }]] } };
    } else value = [{ id: 3, line_ids: [] }];
    return new Response(JSON.stringify(value));
  }, () => {});
  const state = new RecordState(rpc, "test.parent", [repartitionLines(), note], {});
  await state.load();
  state.change("note", "rewrite the lines");
  await state.onchange("note");
  const sent = (calls[2]?.args["values"] as Record<string, unknown[][]>)["line_ids"]!;
  expect(sent.map(command => [command[0], typeof command[1]])).toEqual([[0, "string"], [0, "string"]]);
  expect(sent[0]![1]).not.toEqual(sent[1]![1]);
  expect((state.values["line_ids"] as Record<string, unknown>[]).map(line => [line["repartition_type"], line["sequence"]])).toEqual([["tax", 5], ["tax", 6]]);
  await state.save();
  expect(calls[3]?.args["vals"]).toEqual({ line_ids: [[0, 0, { repartition_type: "tax", sequence: 5 }], [0, 0, { repartition_type: "tax", sequence: 6 }]], note: "rewrite the lines" });
});

/** Record 3 with three stored lines; each onchange waits until the test answers it, oldest first. */
async function heldRecord() {
  const line = (id: number, repartition_type: string) => ({ id, repartition_type, sequence: 1 });
  const stored = { id: 3, name: "Loaded", note: "Loaded", line_ids: [line(1, "base"), line(2, "tax"), line(3, "fee")] };
  const sent: { method: string; args: Record<string, unknown> }[] = [];
  const held: ((value: Record<string, unknown>) => void)[] = [];
  const rpc = new RpcClient(async (path, init) => {
    const method = String(path).split("/").at(-1)!, args = JSON.parse(String(init?.body)) as Record<string, unknown>;
    if (method !== "web_read") sent.push({ method, args });
    return method === "onchange" ? new Promise<Response>(resolve => { held.push(value => resolve(Response.json({ value }))); }) : Response.json([stored]);
  }, () => {});
  const state = new RecordState(rpc, "test.parent", [...fields, note, repartitionLines()], {});
  await state.load(3);
  const answer = async (value: Record<string, unknown> = {}): Promise<void> => {
    await vi.waitFor(() => expect(held).not.toHaveLength(0));
    held.shift()!(value);
  };
  return { state, sent, answer, methods: () => sent.map(({ method }) => method) };
}

test("a change made while an onchange is on its way is kept and computed after it", async () => {
  const { state, sent, answer, methods } = await heldRecord();
  state.change("name", "Typed");
  const first = state.onchange("name");
  state.change("note", "Meanwhile");
  const second = state.onchange("note");
  expect(methods()).toEqual(["onchange"]);
  await answer({ name: "Normalized", note: "Computed" });
  await first;
  expect(state.values).toMatchObject({ name: "Normalized", note: "Meanwhile" });
  await answer();
  await second;
  expect(sent[1]!.args).toMatchObject({ field_names: ["note"], values: { name: "Normalized", note: "Meanwhile" } });
  expect(state.busy).toBe(false);
});

test("a value changed and changed back while an onchange is on its way stays as the user left it", async () => {
  const { state, answer } = await heldRecord();
  state.change("name", "Typed");
  const computing = state.onchange("name");
  state.change("note", "Meanwhile");
  state.change("note", "Loaded");
  await answer({ note: "Computed" });
  await computing;
  expect(state.values).toMatchObject({ name: "Typed", note: "Loaded" });
  expect(state.isChanged("note")).toBe(false);
});

test("an onchange answer joins the lines edited, added and removed while it was on its way", async () => {
  const { state, answer } = await heldRecord();
  state.change("note", "x");
  const computing = state.onchange("note");
  const [base, tax] = state.values["line_ids"] as Record<string, unknown>[];
  state.change("line_ids", [base, { ...tax, repartition_type: "mine", __changed: ["repartition_type"] }, { __key: "line_mine", repartition_type: "new" }]);
  await answer({ line_ids: [[1, 1, { sequence: 5 }], [1, 2, { repartition_type: "server", sequence: 6 }], [1, 3, { sequence: 7 }], [0, 0, { repartition_type: "added", sequence: 8 }]] });
  await computing;
  expect(state.values["line_ids"]).toEqual([
    { id: 1, repartition_type: "base", sequence: 5 },
    { id: 2, repartition_type: "mine", sequence: 6, __changed: ["repartition_type"] },
    { __key: "line_mine", repartition_type: "new" },
    { __key: expect.any(String), repartition_type: "added", sequence: 8 }
  ]);
});

test("save waits for every onchange in the queue, and refuses changes only while it writes", async () => {
  const { state, answer, methods } = await heldRecord();
  state.change("name", "Typed");
  const changes = [state.onchange("name")];
  state.change("note", "Meanwhile");
  changes.push(state.onchange("note"));
  const saving = state.save();
  await answer();
  await changes[0];
  await vi.waitFor(() => expect(methods()).toEqual(["onchange", "onchange"]));
  await answer();
  await Promise.all(changes);
  await vi.waitFor(() => expect(methods()).toEqual(["onchange", "onchange", "web_save"]));
  await saving;
  const again = state.save();
  await vi.waitFor(() => expect(methods()).toHaveLength(4));
  expect(() => state.change("name", "Late")).toThrow("Wait for the current operation to complete.");
  await again;
});

test("a discard drops the onchange that waits behind another", async () => {
  const { state, answer, methods } = await heldRecord();
  state.change("name", "Typed");
  const first = state.onchange("name");
  state.change("note", "Meanwhile");
  const second = state.onchange("note");
  const refused = Promise.all([expect(first).rejects.toThrow("superseded"), expect(second).rejects.toThrow("superseded")]);
  state.discard();
  await answer({ name: "Normalized" });
  await refused;
  expect(methods()).toEqual(["onchange"]);
  expect(state.values).toMatchObject({ name: "Loaded", note: "Loaded" });
  expect(state.busy).toBe(false);
});

test("an onchange command for an unsaved line it cannot name fails loudly", async () => {
  const rpc = new RpcClient(async (path, init) => {
    const args = JSON.parse(String(init?.body)) as Record<string, unknown>;
    const value = String(path).endsWith("default_get") ? { line_ids: [[0, 0, { repartition_type: "base" }]] }
      : (args["field_names"] as string[]).length === 0 ? { value: { line_ids: [[0, 0, { repartition_type: "base" }]] } }
      : { value: { line_ids: [[2, 0, 0]] } };
    return new Response(JSON.stringify(value));
  }, () => {});
  const state = new RecordState(rpc, "test.parent", [repartitionLines(), note], {});
  await state.load();
  state.change("note", "x");
  await expect(state.onchange("note")).rejects.toMatchObject({ kind: "server", message: "Onchange returned a line command for a line it cannot name." });
  expect((state.values["line_ids"] as unknown[]).length).toBe(1);
});

test.each(["many2one", "char","text", "selection", "date", "datetime", "integer", "float", "boolean"] as const)("empty %s uses the RPC null sentinel without changing boolean false", async kind => {
  const field: Field = { name: "optional", kind, label: "Optional", readonly: false, required: false, relation: kind === "many2one" ? "res.company" : null, relationField: null, selection: kind === "selection" ? [["a", "A"]] : null };
  const calls: Record<string, unknown>[] = [];
  const rpc = new RpcClient(async (path, init) => {
    calls.push(JSON.parse(String(init?.body)));
    const value = String(path).endsWith("default_get") ? { optional: false }
      : String(path).endsWith("onchange") ? { value: {} } : [{ id: 4, optional: false }];
    return new Response(JSON.stringify(value));
  }, () => {});
  const state = new RecordState(rpc, "test.note", [field], {});await state.load();
  expect(calls[1]?.["values"]).toEqual({ optional: kind === "boolean" ? false : null });
  await state.save();expect(calls[2]?.["vals"]).toEqual({ optional: kind === "boolean" ? false : null });
});

/// (partial: requested absent placeholder defaults remain canonical record omissions)
test("record defaults preserve absent and malformed placeholder data without synthetic writes", async () => {
  const name: Field = { ...fields[0]!, options: { placeholder_field: { model: "test.note", name: "hint" } } };
  const hint: Field = { ...fields[0]!, name: "hint", label: "Hint", readonly: true, required: false };
  let defaults: Record<string, unknown> = {};
  const rpc = new RpcClient(async path => new Response(JSON.stringify(String(path).endsWith("default_get") ? defaults : { value: {} }), { headers: { "Content-Type": "application/json" } }), () => {});
  const state = new RecordState(rpc, "test.note", [name, hint], {}); await state.load();
  expect(Object.hasOwn(state.values, "hint")).toBe(false); expect(Object.hasOwn(state.values, "name")).toBe(false); expect(state.dirty).toBe(false);
  defaults = { hint: 42 }; await state.load(); expect(state.values["hint"]).toBe(42);
});

test("editable related field shows typed value right after web_save and normalized value upon reload", async () => {
  const companyFields: Field[] = [
    { name: "name", kind: "char", label: "Name", readonly: false, required: true, relation: null, relationField: null, selection: null },
    { name: "website", kind: "char", label: "Website", readonly: false, required: false, relation: null, relationField: null, selection: null },
  ];
  let savedWebsite = "http://acme.example";
  const rpc = new RpcClient(async (path, init) => {
    const p = String(path);
    if (p.endsWith("web_save")) {
      const body = JSON.parse(String(init?.body)) as { vals?: Record<string, unknown> };
      const typedWebsite = body.vals?.["website"] as string;
      return new Response(JSON.stringify([{ id: 1, name: "Acme", website: typedWebsite }]), {
        headers: { "Content-Type": "application/json" },
      });
    }
    return new Response(JSON.stringify([{ id: 1, name: "Acme", website: savedWebsite }]), {
      headers: { "Content-Type": "application/json" },
    });
  }, () => {});

  const state = new RecordState(rpc, "res.company", companyFields, {});
  await state.load(1);
  expect(state.values["website"]).toBe("http://acme.example");

  state.change("website", "sync.example");
  expect(state.dirty).toBe(true);
  await state.save();

  expect(state.dirty).toBe(false);
  expect(state.values["website"]).toBe("sync.example");

  savedWebsite = "http://sync.example";
  await state.load(1);
  expect(state.values["website"]).toBe("http://sync.example");
});



test("a batch of one2many updates looks up each stored line without repeatedly scanning the collection", () => {
  const field: Field = { ...fields[0]!, name: "line_ids", kind: "one2many" };
  let reads = 0;
  const previous = Array.from({ length: 256 }, (_, i) => ({ get id() { reads++; return i + 1; }, amount: 0 }));
  const update = Array.from({ length: previous.length }, (_, i) => [1, previous.length - i, { amount: 5 }]);
  const answer = applyOnchangeUpdate([field], { line_ids: previous }, { line_ids: update }, false);
  expect(reads).toBeLessThan(previous.length * 8);
  expect(answer.values["line_ids"]).toEqual(previous.map(row => ({ id: row.id, amount: 5 })));
  expect(previous.every(row => row.amount === 0)).toBe(true);
});

test("one2many commands keep first-match order and handle removed, relinked and newly persisted rows", () => {
  const field: Field = { ...fields[0]!, name: "line_ids", kind: "one2many" };
  const previous = [{ id: 2, name: "first" }, { id: 2, name: "second" }, { __key: "draft" }];
  const resolve = (commands: unknown[]) => applyOnchangeUpdate([field], { line_ids: previous }, { line_ids: commands }, false).values["line_ids"];
  expect(resolve([[1, 2, { name: "updated" }], [4, 2, {}]])).toEqual([{ id: 2, name: "updated" }, previous[1], previous[2]]);
  expect(resolve([[4, 2, {}], [1, "draft", { id: 7 }], [1, 7, { name: "saved" }], [3, 2, 0], [4, 2, { name: "linked again" }]])).toEqual([
    { __key: "draft", id: 7, name: "saved" }, { id: 2, name: "linked again" },
  ]);
  expect(resolve([[1, 2, {}], [5, 0, 0], [4, 2, {}]])).toEqual([{ id: 2 }]);
  expect(() => resolve([[1, 2, {}], [2, 2, 0], [1, 2, {}]])).toThrow("unknown line");
});
