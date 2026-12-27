/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { afterEach, expect, onTestFinished, test, vi } from "vitest";
import { createFieldControl } from "../src/client/fields.js";
import { describeViews, type Description, type Field, type Subview, type View } from "../src/client/metadata.js";
import { RecordState, applyOnchangeUpdate, lineCommands, lineOnchangeValues, specification, touchNewLine } from "../src/client/record.js";
import { fieldWidgets, type WidgetEnvironment } from "../src/client/registry.js";
import { RpcClient } from "../src/client/transport.js";
import { MessageServices } from "../src/client/messages.js";
import { PopoverService } from "../src/client/popover.js";
import { DialogService } from "../src/client/dialog-service.js";
import type { EditorEnvironment } from "../src/client/editor-types.js";
import { attachSubviews } from "../src/client/x2many.js";
import { click, press, release, tab, type } from "./support/leave-field.js";

let relationServices: EditorEnvironment | undefined;
function relationEnvironment(): EditorEnvironment {
  if (!relationServices) { const report = (error: unknown): void => { throw error; }; relationServices = { messages: { popovers: new PopoverService(document.body), dialogs: new DialogService(report) }, report }; }
  return relationServices;
}
afterEach(() => { relationServices?.messages.popovers.dispose(); relationServices?.messages.dialogs.dispose(); relationServices = undefined; document.body.replaceChildren(); });


const field = (name: string, kind: Field["kind"], extra: Partial<Field> = {}): Field =>
  ({ name, kind, label: name, required: false, readonly: false, relation: null, relationField: null, selection: null, ...extra });
const title = field("title", "char", { label: "Title", required: true });
const year = field("publication_year", "integer", { label: "Year" });
const author = field("author_id", "many2one", { label: "Author", required: true, relation: "library.author" });
const formView: View = {
  type: "form", mode: "record", fields: [title, year, author],
  nodes: [{ kind: "root", children: [{ kind: "sheet", children: [
    { kind: "field", field: title, label: "Title", widget: "char" },
    { kind: "field", field: year, label: "Year", widget: "integer" },
    { kind: "field", field: author, label: "Author", widget: "many2one" }
  ] }] }]
};
const subview: Subview = { model: "library.book", list: [title, year], form: formView, fields: new Map([[title.name, title], [year.name, year], [author.name, author]]) };
const books = (): Field => field("book_ids", "one2many", { label: "Books", relation: "library.book", relationField: "author_id", subview });
const jobs: Promise<void>[] = [];
const reports: unknown[] = [];
const run = (job: () => Promise<void>): void => { jobs.push(job()); };
Object.defineProperty(HTMLDialogElement.prototype, "showModal", { configurable: true, value: function (this: HTMLDialogElement) { this.open = true; } });
Object.defineProperty(HTMLDialogElement.prototype, "close", { configurable: true, value: function (this: HTMLDialogElement) { this.open = false; } });
afterEach(() => { document.body.replaceChildren(); jobs.length = 0; reports.length = 0; });

function rpcWith(answer: (path: string, body: Record<string, unknown>) => unknown, calls: { path: string; body: Record<string, unknown> }[] = []): RpcClient {
  return new RpcClient(async (path, init) => {
    const body = JSON.parse(String(init?.body)) as Record<string, unknown>;
    calls.push({ path: String(path), body });
    const raw = answer(String(path), body);
    const payload = String(path).endsWith("/onchange") && (raw === undefined || typeof raw !== "object" || raw === null || !Object.hasOwn(raw, "value")) ? { value: {} } : raw;
    return new Response(JSON.stringify(payload), { headers: { "Content-Type": "application/json" } });
  }, () => {});
}
function render(value: unknown, change = vi.fn(), rpc = rpcWith(() => ({})), target = books(), signal?: AbortSignal): { node: HTMLElement; change: typeof change } {
  const handle = fieldWidgets.get("one2many").render({ field: target, value, change, rpc, context: {}, run, signal, report: error => { reports.push(error); } });
  document.body.append(handle.node);
  return { node: handle.node, change };
}

test("an opted-in draft line cell stages its value before Save and is read-only on a locked parent", () => {
  const key = "draft_cell_test";
  fieldWidgets.add(key, { editableLineCell: true, kinds: ["char"], render: env => {
    const node = document.createElement("button");
    node.textContent = "Edit label"; node.disabled = env.field.readonly;
    node.onclick = () => env.change("Reassigned");
    return { node, dispose() {} };
  } });
  try {
    const cell = { ...title, widget: key };
    const owner = { ...books(), subview: { ...subview, list: [cell, year] } };
    const old = [{ id: 4, title: "Kept", publication_year: 2025, __changed: ["publication_year"] }];
    const { node, change } = render(old, vi.fn(), rpcWith(() => ({ value: {} })), owner);
    node.querySelector<HTMLButtonElement>("tbody td button")!.click();
    expect(lineCommands(owner, change.mock.lastCall![0], old)).toEqual([
      [1, 4, { title: "Reassigned", publication_year: 2025 }]
    ]);
    const locked = render(old, vi.fn(), undefined, { ...owner, readonly: true });
    expect(locked.node.querySelector<HTMLButtonElement>("tbody td button")!.disabled).toBe(true);
  } finally { fieldWidgets.remove(key); }
});

test("a new line sends an emptied many2many as the empty set and leaves an untouched empty one to the server", () => {
  const taxes = field("tax_ids", "many2many", { label: "Taxes", relation: "account.tax" });
  const lines: Subview = { model: "library.book", list: [title, taxes], form: undefined, fields: new Map([[title.name, title], [taxes.name, taxes]]) };
  const owner = field("book_ids", "one2many", { label: "Books", relation: "library.book", relationField: "author_id", subview: lines });
  touchNewLine("line_emptied", ["tax_ids"]);
  expect(lineCommands(owner, [
    { title: "Untouched", tax_ids: [], __key: "line_untouched" },
    { title: "Emptied", tax_ids: [], __key: "line_emptied" },
    { title: "Chosen", tax_ids: [{ id: 7 }], __key: "line_chosen" },
    { id: 4, title: "Stored", tax_ids: [], __changed: ["tax_ids"] }
  ], [{ id: 4, title: "Stored", tax_ids: [{ id: 7 }] }])).toEqual([
    [0, 0, { title: "Untouched" }],
    [0, 0, { title: "Emptied", tax_ids: [[6, 0, []]] }],
    [0, 0, { title: "Chosen", tax_ids: [[6, 0, [7]]] }],
    [1, 4, { tax_ids: [[6, 0, []]] }]
  ]);
});

test("one2many lines become create, update and delete commands against the stored lines", () => {
  const stored = [{ id: 1, title: "Kept" }, { id: 2, title: "Edited" }, { id: 3, title: "Removed" }];
  const current = [stored[0], { id: 2, title: "Edited again", publication_year: 1990, __changed: ["title"] }, { title: "New", publication_year: 2005, __key: "line_1" }];
  expect(lineCommands(books(), current, stored)).toEqual([
    [1, 2, { title: "Edited again" }],
    [0, 0, { title: "New", publication_year: 2005 }],
    [2, 3, 0]
  ]);
  expect(lineCommands(books(), stored, stored)).toEqual([]);
});

test("embedded lines leave the required inverse to the parent on create and update", () => {
  const old = [{ id: 4, title: "Stored", author_id: {id: 7} }];
  const draft = [
    { title: "New", author_id: false },
    { ...old[0], title: "Edited", author_id: {id: 99}, __changed: ["title", "author_id"] }
  ];
  expect(lineCommands(books(), draft, old)).toEqual([
    [0, 0, {title: "New"}], [1, 4, {title: "Edited"}]
  ]);
});

test("a one2many reads its lines with the fields of its embedded list and line form", () => {
  expect(specification([books()])).toEqual({ book_ids: { fields: {
    display_name: {}, title: {}, publication_year: {}, author_id: { fields: { display_name: {} } }
  } } });
  // Without the line views only the names are read.
  expect(specification([field("book_ids", "one2many", { relation: "library.book", relationField: "author_id" })]))
    .toEqual({ book_ids: { fields: { display_name: {} } } });
});

test("the embedded list shows the list columns, removes a line and adds one through the line dialog", async () => {
  const calls: { path: string; body: Record<string, unknown> }[] = [];
  const rpc = rpcWith(path => path.endsWith("default_get") ? { publication_year: 2026 } : {}, calls);
  const { node, change } = render([{ id: 1, title: "Dune", publication_year: 1965 }], vi.fn(), rpc);
  expect([...node.querySelectorAll("th")].map(th => th.textContent)).toEqual(["Title", "Year", "Actions"]);
  // Cells use the list widgets; without a numeric locale (this fixture passes none) the integer widget shows the plain
  // number; the record form passes its numeric locale to the one2many (RecordForm in app.ts).
  expect([...node.querySelectorAll("tbody td")].slice(0, 2).map(td => td.textContent)).toEqual(["Dune", "1965"]);

  node.querySelector<HTMLButtonElement>(".x2many-remove")!.click();
  expect(change).toHaveBeenLastCalledWith([]);

  node.querySelector<HTMLButtonElement>(".x2many-detail-add")!.click();
  await Promise.all(jobs);
  expect(calls[0]).toMatchObject({ path: "/erp/json/2/library.book/default_get", body: { fields: ["title", "publication_year"] } });
  const dialog = document.querySelector<HTMLDialogElement>("dialog.x2many-dialog")!;
  expect(dialog.querySelector("h2")!.textContent).toBe("Create Books");
  // The inverse many2one is set by the server, never shown in the line form.
  expect(dialog.querySelector('[name="author_id"]')).toBeNull();
  const save = [...dialog.querySelectorAll("button")].find(b => b.textContent === "Save & Close")!;
  save.click();
  await vi.waitFor(() => expect(reports).toEqual([expect.objectContaining({ kind: "validation", message: "Title is required." })]));
  expect(change).toHaveBeenCalledTimes(1);
  expect(dialog.isConnected).toBe(true);
  const input = dialog.querySelector<HTMLInputElement>('input[name="title"]')!;
  input.value = "Children of Dune"; input.dispatchEvent(new Event("change"));
  [...document.querySelectorAll<HTMLButtonElement>("dialog.x2many-dialog button")].find(b => b.textContent === "Save & Close")!.click();
  await vi.waitFor(() => expect(change).toHaveBeenCalledTimes(2));
  expect(change).toHaveBeenLastCalledWith([
    expect.objectContaining({ title: "Children of Dune", publication_year: 2026, __key: expect.any(String) })
  ]);
  expect(document.querySelector("dialog.x2many-dialog")).toBeNull();
});

test("editing a stored line records which fields changed; a read-only one2many opens lines read-only", async () => {
  const { node, change } = render([{ id: 4, title: "Foundation", publication_year: 1951 }]);
  node.querySelector<HTMLElement>(".x2many-open-form")!.click();
  await Promise.all(jobs);
  const dialog = document.querySelector<HTMLDialogElement>("dialog.x2many-dialog")!;
  const yearInput = dialog.querySelector<HTMLInputElement>('input[name="publication_year"]')!;
  yearInput.value = "1952"; yearInput.dispatchEvent(new Event("change"));
  [...document.querySelectorAll<HTMLButtonElement>("dialog.x2many-dialog button")].find(b => b.textContent === "Save & Close")!.click();
  await vi.waitFor(() => expect(change).toHaveBeenCalled());
  expect(change).toHaveBeenCalledWith([{ id: 4, title: "Foundation", publication_year: 1952, __changed: ["publication_year"] }]);

  const readonly = render([{ id: 4, title: "Foundation" }], vi.fn(), undefined, { ...books(), readonly: true });
  expect(readonly.node.querySelector(".x2many-add")).toBeNull();
  expect(readonly.node.querySelector(".x2many-remove")).toBeNull();
  readonly.node.querySelector<HTMLElement>("tbody tr")!.click();
  await Promise.all(jobs);
  const view = document.querySelector<HTMLDialogElement>("dialog.x2many-dialog")!;
  expect(view.querySelector('input[name="title"]')).toBeNull();
  expect(view.textContent).toContain("Foundation");
  expect([...view.querySelectorAll("button")].map(b => b.getAttribute("aria-label") ?? b.textContent)).toEqual(["Close"]);
  expect(view.querySelector<HTMLElement>(".message-dialog-footer")?.hidden).toBe(true);
});

test("a stored line saved through the form is written as one2many commands", async () => {
  const calls: { path: string; body: Record<string, unknown> }[] = [];
  const rpc = rpcWith(path => path.endsWith("web_save")
    ? [{ id: 9, name: "Le Guin", book_ids: [{ id: 2, title: "Earthsea" }] }]
    : [{ id: 9, name: "Le Guin", book_ids: [{ id: 1, title: "Old" }, { id: 2, title: "Earthsea" }] }], calls);
  const state = new RecordState(rpc, "library.author", [field("name", "char"), books()], {});
  await state.load(9);
  state.change("book_ids", [{ id: 2, title: "Earthsea, revised", __changed: ["title"] }, { title: "Lavinia", __key: "line_9" }]);
  await state.save();
  expect(calls.at(-1)!.body["vals"]).toEqual({ book_ids: [[1, 2, { title: "Earthsea, revised" }], [0, 0, { title: "Lavinia" }], [2, 1, 0]] });
  expect(state.values["book_ids"]).toEqual([{ id: 2, title: "Earthsea" }]);
});

test.each([[false, false], [false, true], [true, false]])("line lists respect create=%s and delete=%s independently", async (canCreate, canDelete) => {
  const owner = books(), view: View = { ...formView, fields: [owner], nodes: [] };
  const parent: Description = { model: "library.author", fields: new Map(), views: new Map([["form", view]]) };
  const list: View = { type: "list", mode: "record", nodes: [], fields: [title, year], canCreate, canDelete };
  await attachSubviews(parent, view, async () => ({ model: "library.book", fields: new Map(subview.fields), views: new Map([["list", list], ["form", formView]]) }));
  const { node } = render([{ id: 1, title: "Editable" }], vi.fn(), undefined, owner);
  expect(Boolean(node.querySelector(".x2many-add"))).toBe(canCreate);
  expect(Boolean(node.querySelector(".x2many-detail-add"))).toBe(canCreate);
  expect(Boolean(node.querySelector(".x2many-remove"))).toBe(canDelete);
  expect(node.querySelector(".x2many-open-form")).not.toBeNull();
});

test("one2many metadata requires its inverse, and the comodel views hide it", async () => {
  const raw = (relationField: string | null) => ({ wire_major: 1, registry_version: "r1", description_version: "d1", model: "library.author",
    fields: { "library.author": { book_ids: { type: "one2many", label: "Books", required: false, readonly: false, selection: null, relation: "library.book", relation_field: relationField } } },
    views: [{ identity: { kind: "generated" }, type: "form", schema_major: 1, renderer: "web.form", root: 0, nodes: [{ kind: "form", record_mode: "record", children: [1] },
      { kind: "field", force_save: false, field: { model: "library.author", name: "book_ids" }, widget: "one2many", options: {}, modifiers: { readonly: null, required: null, invisible: null }, label: "Books" }] }], notices: [] });
  expect(() => describeViews(raw(null), "library.author", "r1")).toThrowError(expect.objectContaining({ kind: "server" }));
  const description = describeViews(raw("author_id"), "library.author", "r1");
  const view = description.views.get("form")!;
  const comodel: Description = { model: "library.book", fields: new Map(subview.fields), views: new Map([["list", { type: "list", mode: "record", nodes: [], fields: [title, author] }], ["form", formView]]) };
  await attachSubviews(description, view, async () => comodel);
  expect(view.fields[0]!.subview!.list.map(f => f.name)).toEqual(["title"]);
  expect(description.fields.get("book_ids")!.subview).toBeUndefined();
  expect(view.fields[0]!.subview).toBeDefined();

  // a field that names a list for its lines asks the comodel's views with it; two fields on one comodel are two requests
  const str = (value: string) => ({ kind: "literal" as const, value: { kind: "str" as const, value } });
  const named = { ...view.fields[0]!, name: "draft_book_ids", subview: undefined, options: { context: { schema: 1, nodes: [str("list_view_ref"), str("library.view_draft_book_list"), { kind: "dict" as const, items: [[0, 1]] as [number, number][] }] } } };
  const plain = { ...view.fields[0]!, subview: undefined }, asked: unknown[] = [];
  const short: Description = { ...comodel, views: new Map([["list", { type: "list", mode: "record", nodes: [], fields: [title] }], ["form", formView]]) };
  await attachSubviews(description, { ...view, nodes: [], fields: [plain, named] }, async (relation, refs) => { asked.push([relation, refs]); return refs ? short : comodel; });
  expect(asked).toEqual([["library.book", undefined], ["library.book", { list_view_ref: "library.view_draft_book_list" }]]);
  expect((named as Field).subview).toBeDefined();
  expect((named as Field).subview).not.toBe((plain as Field).subview);

  const failing = describeViews(raw("author_id"), "library.author", "r1");
  await attachSubviews(failing, failing.views.get("form")!, async () => { throw new Error("Access denied to library.book."); });
  const { node } = render([], vi.fn(), undefined, failing.views.get("form")!.fields[0]!);
  expect(node.querySelector(".x2many-note")!.textContent).toBe("These lines cannot be shown: Access denied to library.book.");
  expect(node.querySelector(".x2many-add")).toBeNull();
});

test("the line views of one level are requested together, not one after another", async () => {
  const books = field("book_ids", "one2many", { label: "Books", relation: "library.book", relationField: "author_id" });
  const loans = field("loan_ids", "one2many", { label: "Loans", relation: "library.loan", relationField: "author_id" });
  const form: View = { type: "form", mode: "record", fields: [books, loans], nodes: [] };
  const asked: string[] = [], answers: (() => void)[] = [];
  const load = (model: string): Promise<Description> => new Promise(resolve => {
    asked.push(model);
    answers.push(() => resolve({ model, fields: new Map(), views: new Map([["list", { type: "list", mode: "record", nodes: [], fields: [title] }]]) }));
  });
  const done = attachSubviews({ model: "library.author", fields: new Map(), views: new Map([["form", form]]) }, form, load);
  // Both requests are out before either answers.
  await vi.waitFor(() => expect(asked).toEqual(["library.book", "library.loan"]));
  answers.forEach(answer => answer());
  await done;
  expect(books.subview?.model).toBe("library.book");
  expect(loans.subview?.model).toBe("library.loan");
});

test("a line form's own one2many gets the comodel list columns; a model already on the chain keeps the name list", async () => {
  // Owner report 2026-11-04: Author → Books → open a book → its Loans showed only "Name" with
  // "sample_library.loan,21", because only the opened form's one2many fields had their views attached.
  const loanBook = field("book_id", "many2one", { label: "Book", relation: "library.book" });
  const borrower = field("borrower_id", "many2one", { label: "Borrower", relation: "res.partner" });
  const due = field("due_date", "date", { label: "Due Date" });
  const loanForm: View = { type: "form", mode: "record", fields: [loanBook, borrower, due], nodes: [] };
  const loans = field("loan_ids", "one2many", { label: "Loans", relation: "library.loan", relationField: "book_id" });
  const bookForm: View = { type: "form", mode: "record", fields: [title, author, loans], nodes: [] };
  const children = field("child_ids", "one2many", { label: "Contacts", relation: "res.partner", relationField: "parent_id" });
  const partnerForm: View = { type: "form", mode: "record", fields: [field("name", "char"), children], nodes: [] };
  const describe = (model: string, list: Field[], form: View): Description =>
    ({ model, fields: new Map(form.fields.map(f => [f.name, f])), views: new Map([["list", { type: "list", mode: "record", nodes: [], fields: list }], ["form", form]]) });
  const comodels: Record<string, Description> = {
    "library.book": describe("library.book", [title, author], bookForm),
    "library.loan": describe("library.loan", [loanBook, borrower, due], loanForm),
    "res.partner": describe("res.partner", [field("name", "char")], partnerForm)
  };
  const loaded: string[] = [];
  const load = async (model: string): Promise<Description> => { loaded.push(model); return comodels[model]!; };

  const bookIds = field("book_ids", "one2many", { label: "Books", relation: "library.book", relationField: "author_id" });
  const authorForm: View = { type: "form", mode: "record", fields: [field("name", "char"), bookIds], nodes: [] };
  await attachSubviews({ model: "library.author", fields: new Map(), views: new Map([["form", authorForm]]) }, authorForm, load);
  const nested = bookIds.subview!.form!.fields.find(f => f.name === "loan_ids")!;
  // The inverse (book_id) is hidden in the book's loan list, as for the top level.
  expect(nested.subview!.list.map(f => f.name)).toEqual(["borrower_id", "due_date"]);
  expect(loaded).toEqual(["library.book", "library.loan"]);
  const spec = specification(authorForm.fields) as { book_ids: { fields: { loan_ids: { fields: Record<string, unknown> } } } };
  expect(Object.keys(spec.book_ids.fields.loan_ids.fields)).toEqual(expect.arrayContaining(["display_name", "borrower_id", "due_date"]));

  // A partner's contacts are partners: the nested child_ids is not expanded again, and the
  // specification is finite.
  const top = field("child_ids", "one2many", { label: "Contacts", relation: "res.partner", relationField: "parent_id" });
  const topForm: View = { type: "form", mode: "record", fields: [top], nodes: [] };
  await attachSubviews({ model: "res.partner", fields: new Map(), views: new Map([["form", topForm]]) }, topForm, load);
  expect(top.subview!.list.map(f => f.name)).toEqual(["name"]);
  expect(partnerForm.fields.find(f => f.name === "child_ids")!.subview).toBeUndefined();
  expect(() => JSON.stringify(specification(topForm.fields))).not.toThrow();
});

test("many2many tags add from the suggestions, quick-create a typed name and remove with Backspace", async () => {
  const calls: { path: string; body: Record<string, unknown> }[] = [];
  const rpc = rpcWith(path => path.endsWith("name_create") ? [12, "Space Opera"] : [{ id: 3, display_name: "Fantasy" }, { id: 5, display_name: "Science Fiction" }], calls);
  const genres = field("genre_ids", "many2many", { label: "Genres", relation: "library.genre" });
  const changed = vi.fn();
  const control = createFieldControl({ field: genres, value: [{ id: 3, display_name: "Fantasy" }], rpc: rpc, context: {}, change: changed, run: run, editor: relationEnvironment() });
  document.body.append(control.node);
  expect([...control.node.querySelectorAll(".relation-chip-name")].map(n => n.textContent)).toEqual(["Fantasy"]);
  const input = control.node.querySelector<HTMLInputElement>("input.many2many-input")!;
  input.value = "sci"; input.dispatchEvent(new Event("input"));
  await Promise.all(jobs);
  // The tag already linked is not offered again; the typed text can be created.
  await vi.waitFor(() => expect([...document.querySelectorAll("[role=option]:not([aria-disabled=true])")].map(n => n.textContent)).toEqual(["Science Fiction", "Search more…", 'Create "sci"']));
  document.querySelector<HTMLElement>("[role=option]:not([aria-disabled=true])")!.click();
  expect(changed).toHaveBeenLastCalledWith([{ id: 3, display_name: "Fantasy" }, { id: 5, display_name: "Science Fiction" }]);

  input.value = "Space Opera"; input.dispatchEvent(new Event("input"));
  await vi.waitFor(() => expect([...document.querySelectorAll("[role=option]")].at(-1)?.textContent).toBe('Create "Space Opera"'));
  await Promise.all(jobs);
  [...document.querySelectorAll<HTMLElement>("[role=option]:not([aria-disabled=true])")].at(-1)!.click();
  // The next name may be typed while the server creates this one.
  expect(input.value).toBe("");
  input.value = "Hist";
  await Promise.all(jobs);
  expect(input.value).toBe("Hist");
  expect([...control.node.querySelectorAll(".relation-chip-name")].map(n => n.textContent)).toEqual(["Fantasy", "Science Fiction", "Space Opera"]);
  expect(calls.at(-1)).toMatchObject({ path: "/erp/json/2/library.genre/name_create", body: { name: "Space Opera" } });
  expect(changed).toHaveBeenLastCalledWith([{ id: 3, display_name: "Fantasy" }, { id: 12, display_name: "Space Opera" }]);

  input.value = "";
  input.dispatchEvent(new KeyboardEvent("keydown", { key: "Backspace" }));
  expect(changed).toHaveBeenLastCalledWith([]);
  expect([...control.node.querySelectorAll(".relation-chip-name")].map(n => n.textContent)).toEqual(["Fantasy", "Science Fiction"]);
  control.dispose();
});


test("many2many tags offer Search more…, which opens the picker without the chosen records and adds the pick", async () => {
  const calls: { path: string; body: Record<string, unknown> }[] = [];
  const rpc = rpcWith(() => [{ id: 5, display_name: "Science Fiction" }, { id: 7, display_name: "Space Opera" }], calls);
  const genres = field("genre_ids", "many2many", { label: "Genres", relation: "library.genre" });
  const changed = vi.fn();
  const control = createFieldControl({ field: genres, value: [{ id: 3, display_name: "Fantasy" }], rpc, context: {}, change: changed, run, editor: relationEnvironment() });
  document.body.append(control.node);
  const input = control.node.querySelector<HTMLInputElement>("input.many2many-input")!;
  input.value = "s"; input.dispatchEvent(new Event("input"));
  await Promise.all(jobs);
  const more = () => [...document.querySelectorAll<HTMLElement>("[role=option]")].find(option => option.textContent === "Search more…");
  await vi.waitFor(() => expect(more()).toBeDefined());
  more()!.click();
  await vi.waitFor(() => expect(document.querySelector("dialog [data-record-id='7']")).not.toBeNull());
  const search = calls.filter(call => call.path.endsWith("/web_name_search")).at(-1)!;
  expect(search.body["domain"]).toEqual([["id", "not in", [3]]]);
  document.querySelector<HTMLButtonElement>("dialog [data-record-id='7']")!.click();
  await vi.waitFor(() => expect(changed).toHaveBeenLastCalledWith([{ id: 3, display_name: "Fantasy" }, expect.objectContaining({ id: 7, display_name: "Space Opera" })]));
  control.dispose();
});

test("a coloured tag taken from Search more… is drawn without a colour until it is read back", async () => {
  const rpc = rpcWith(() => [{ id: 7, display_name: "Urgent", color: 2 }]);
  const tags = field("tag_ids", "many2many", { label: "Tags", relation: "library.tag", widget: "many2many_tags", options: { color_field: { model: "library.tag", name: "color" } } });
  const changed = vi.fn();
  const control = createFieldControl({ field: tags, value: [], rpc, context: {}, change: changed, run, editor: relationEnvironment() });
  document.body.append(control.node);
  const input = control.node.querySelector<HTMLInputElement>("input.many2many-input")!;
  input.value = "u"; input.dispatchEvent(new Event("input"));
  await Promise.all(jobs);
  const more = () => [...document.querySelectorAll<HTMLElement>("[role=option]")].find(option => option.textContent === "Search more…");
  await vi.waitFor(() => expect(more()).toBeDefined());
  more()!.click();
  await vi.waitFor(() => expect(document.querySelector("dialog [data-record-id='7']")).not.toBeNull());
  document.querySelector<HTMLButtonElement>("dialog [data-record-id='7']")!.click();
  await vi.waitFor(() => expect(changed).toHaveBeenCalled());
  control.dispose();
  const again = createFieldControl({ field: tags, value: changed.mock.lastCall![0], rpc, context: {}, change: vi.fn(), run, editor: relationEnvironment() });
  expect(again.node.querySelector(".relation-chip-name")!.textContent).toBe("Urgent");
  again.dispose();
});

test("disposing a record scope removes a line modal without flushing staged edits", async () => {
  const abort = new AbortController();
  const { node, change } = render([], vi.fn(), rpcWith(() => ({title:"Draft"})), books(), abort.signal);
  node.querySelector<HTMLButtonElement>(".x2many-detail-add")!.click(); await Promise.all(jobs);
  const dialog = document.querySelector<HTMLDialogElement>(".x2many-dialog")!;
  expect(dialog).not.toBeNull();
  [...dialog.querySelectorAll("button")].find(b=>b.textContent==="Save & New")!.click();
  abort.abort();
  await Promise.resolve();
  expect(document.querySelector(".x2many-dialog")).toBeNull();
  expect(change).not.toHaveBeenCalled();
});

test("a disposed scope cannot open a line modal after delayed defaults", async () => {
  const abort = new AbortController(); let resolve: ((value: Response) => void) | undefined;
  const rpc = new RpcClient(() => new Promise<Response>(done => {resolve=done;}),()=>{});
  const { node } = render([], vi.fn(), rpc, books(), abort.signal);
  node.querySelector<HTMLButtonElement>(".x2many-detail-add")!.click();
  abort.abort(); resolve!(new Response(JSON.stringify({title:"Late"}),{headers:{"Content-Type":"application/json"}}));
  await Promise.all(jobs);
  expect(document.querySelector(".x2many-dialog")).toBeNull();
});

test("Save & New then Discard preserves saved draft lines and drops only the current draft", async () => {
  const { node, change } = render([], vi.fn(), rpcWith(() => ({title:"Saved draft"})));
  node.querySelector<HTMLButtonElement>(".x2many-detail-add")!.click(); await Promise.all(jobs);
  const first = document.querySelector<HTMLInputElement>('.x2many-dialog input[name="title"]')!;
  [...document.querySelectorAll<HTMLButtonElement>(".x2many-dialog button")].find(b=>b.textContent==="Save & New")!.click();
  await vi.waitFor(()=>expect(document.querySelector<HTMLInputElement>('.x2many-dialog input[name="title"]')).not.toBe(first));
  const next = document.querySelector<HTMLInputElement>('.x2many-dialog input[name="title"]')!;
  next.value="Discard this draft"; next.dispatchEvent(new Event("change"));
  [...document.querySelectorAll<HTMLButtonElement>(".x2many-dialog button")].find(b=>b.textContent==="Discard")!.click();
  expect(change).toHaveBeenCalledTimes(1);
  expect(change).toHaveBeenCalledWith([expect.objectContaining({title:"Saved draft",__key:expect.any(String)})]);
});

/// (partial: readonly parent line dialogs keep both paired range inputs readonly)
test("readonly line dialog propagates policy into every range endpoint", async () => {
  const { MessageServices } = await import("../src/client/messages.js");
  const start = field("start", "date", { widget: "daterange", options: { end_date_field: { model: "fixture.line", name: "end" }, always_range: true } });
  const end = field("end", "date");
  const lineForm: View = { type: "form", mode: "record", fields: [start, end], nodes: [{ kind: "root", children: [{ kind: "field", field: start, widget: "daterange", label: "Start" }] }] };
  const target = { ...books(), readonly: true, subview: { model: "fixture.line", list: [start], form: lineForm, fields: new Map([["start", start], ["end", end]]) } };
  const messages = new MessageServices(document.body, error => { reports.push(error); }), change = vi.fn();
  const handle = fieldWidgets.get("one2many").render({ field: target, value: [{ id: 1, start: "2026-11-04", end: "2026-11-05" }], change, rpc: rpcWith(() => ({})), context: {}, messages, editorLocale: { lang: "en_GB", tz: "UTC", date_format: "%d/%m/%Y", time_format: "%H:%M:%S" }, run, report: error => { reports.push(error); } });
  document.body.append(handle.node); handle.node.querySelector<HTMLElement>(".x2many-row-open")!.click(); await Promise.all(jobs);
  const dialog = document.querySelector<HTMLDialogElement>("dialog")!, inputs = dialog.querySelectorAll<HTMLInputElement>("input");
  expect(inputs).toHaveLength(2); for (const input of inputs) expect(input.disabled).toBe(true);
  expect(dialog.querySelector('[aria-haspopup="dialog"]')).toBeNull();
  dialog.querySelector<HTMLButtonElement>('button[aria-label="Close"]')!.click();
  expect(change).not.toHaveBeenCalled(); expect(reports).toEqual([]); handle.dispose(); messages.dispose();
});

/// (partial: mounted line modifiers and required validation precede parent commands)
test("line dialog reevaluates readonly invisible and required modifiers before commit", async () => {
  const { decodeAst, parseBoundedJson } = await import("../../../../web/packages/expr/src/index.js");
  const expression = decodeAst(parseBoundedJson('{"schema":1,"nodes":[{"kind":"name","name":"locked"}]}'));
  const locked = field("locked", "boolean"), title = field("title", "char", { modifiers: { readonly: expression, required: null, invisible: null } }), secret = field("secret", "char", { modifiers: { readonly: null, required: null, invisible: expression } }), code = field("code", "char", { modifiers: { readonly: null, required: expression, invisible: null } });
  const fields = [locked, title, secret, code];
  const form: View = { type: "form", mode: "record", fields, nodes: [{ kind: "root", children: fields.map(field => ({ kind: "field", field, label: field.label, widget: field.kind })) }] };
  const target = { ...books(), subview: { model: "fixture.line", list: [title], form, fields: new Map(fields.map(field => [field.name, field])) } };
  const before = [{ id: 1, locked: false, title: "Keep", secret: "Private", code: false }], change = vi.fn();
  const handle = render(before, change, rpcWith(() => ({})), target);
  handle.node.querySelector<HTMLElement>(".x2many-open-form")!.click(); await Promise.all(jobs);
  const dialog = document.querySelector<HTMLDialogElement>("dialog")!;
  const checkbox = dialog.querySelector<HTMLInputElement>('[name="locked"]')!; checkbox.checked = true; checkbox.dispatchEvent(new Event("change"));
  expect(dialog.querySelector('[name="title"]')).toBeNull(); expect(dialog.querySelector('[name="secret"]')).toBeNull();
  expect(dialog.querySelector<HTMLInputElement>('[name="code"]')!.required).toBe(true);
  const save = (): void => [...dialog.querySelectorAll("button")].find(button => button.textContent === "Save & Close")!.click();
  save(); await vi.waitFor(() => expect(reports[0]).toMatchObject({ kind: "validation", message: "code is required." })); expect(dialog.isConnected).toBe(true);
  const input = dialog.querySelector<HTMLInputElement>('[name="code"]')!; input.value = "Set"; input.dispatchEvent(new Event("change")); save();
  await vi.waitFor(() => expect(change).toHaveBeenCalledOnce()); expect(lineCommands(target, change.mock.calls[0]![0], before)).toEqual([[1, 1, { locked: true, code: "Set" }]]);
});

/// (partial: asynchronous monetary line drafts survive unrelated line rerenders)
test("line dialog retains invalid monetary draft through cached currency remount", async () => {
  const { MessageServices } = await import("../src/client/messages.js");
  const amount = field("amount", "monetary", { widget: "monetary", options: { currency_field: { model: "fixture.line", name: "currency_id" } } }), currency = field("currency_id", "many2one", { relation: "res.currency", readonly: true, invisible: true }), name = field("name", "char");
  const form: View = { type: "form", mode: "record", fields: [amount, currency, name], nodes: [{ kind: "root", children: [amount, name].map(field => ({ kind: "field", field, label: field.label, widget: field.widget ?? field.kind })) }] };
  const target = { ...books(), subview: { model: "fixture.line", list: [name], form, fields: new Map([amount, currency, name].map(field => [field.name, field])) } };
  const messages = new MessageServices(document.body, error => { reports.push(error); }), change = vi.fn();
  const rpc = rpcWith(() => [{ id: 1, symbol: "€", position: "after", decimal_places: 2 }]);
  const handle = fieldWidgets.get("one2many").render({ field: target, value: [{ id: 1, amount: 2, currency_id: { id: 1 }, name: "Before" }], change, rpc, context: {}, messages, numericLocale: { decimal_point: ",", thousands_sep: ".", grouping: [3, 0] }, run, report: error => { reports.push(error); } });
  document.body.append(handle.node); handle.node.querySelector<HTMLElement>(".x2many-open-form")!.click(); await Promise.all(jobs); await new Promise(done => setTimeout(done, 0));
  const dialog = document.querySelector<HTMLDialogElement>("dialog")!;
  const input = dialog.querySelector<HTMLInputElement>('[name="amount"]')!; input.value = "invalid"; input.dispatchEvent(new Event("input"));
  const other = dialog.querySelector<HTMLInputElement>('[name="name"]')!; other.value = "After"; other.dispatchEvent(new Event("change")); await new Promise(done => setTimeout(done, 0));
  const restored = dialog.querySelector<HTMLInputElement>('[name="amount"]')!; expect(restored.value).toBe("invalid"); expect(restored.validity.valid).toBe(false);
  [...dialog.querySelectorAll("button")].find(button => button.textContent === "Save & Close")!.click();
  await vi.waitFor(() => expect(reports[0]).toMatchObject({ kind: "validation", message: "Correct the invalid line fields before saving." }));
  expect(change).not.toHaveBeenCalled();
  [...dialog.querySelectorAll("button")].find(button => button.textContent === "Discard")!.click(); handle.dispose(); messages.dispose();
});

/// (partial: new line default_get omissions are empty authorized placeholder dependencies)
/// (partial: mounted new selection line opens with an absent optional hint)
test("new line opens when default_get omits an optional text placeholder dependency", async () => {
  const { MessageServices } = await import("../src/client/messages.js");
  const hint = field("hint", "char", { readonly: true, invisible: true });
  const ref = { model: "fixture.line", name: "hint" };
  const title = field("title", "char", { options: { placeholder_field: ref } });
  const choice = field("choice", "selection", { selection: [["a", "A"]], options: { placeholder_field: ref } });
  const date = field("date", "date", { options: { placeholder_field: ref } });
  const contact = field("contact", "many2one", { relation: "fixture.contact", options: { placeholder_field: ref, no_create: true } });
  const hintB = field("hint_b", "char", { readonly: true, invisible: true });
  const titleB = { ...title, options: { placeholder_field: { model: "fixture.line", name: "hint_b" } } };
  const fields = [title, titleB, choice, date, contact, hint, hintB];
  const form: View = { type: "form", mode: "record", fields, nodes: [{ kind: "root", children: fields.filter(f => !f.invisible).map(field => ({ kind: "field", field, label: field.label, widget: field.kind })) }] };
  const target = { ...books(), subview: { model: "fixture.line", list: [title], form, fields: new Map(fields.map(field => [field.name, field])) } };
  const messages = new MessageServices(document.body, error => { reports.push(error); });
  const handle = fieldWidgets.get("one2many").render({ field: target, value: [], change: vi.fn(), rpc: rpcWith(() => ({})), context: {}, messages, editorLocale: { lang: "en_GB", tz: "UTC", date_format: "%d/%m/%Y", time_format: "%H:%M:%S" }, run, report: error => { reports.push(error); } });
  document.body.append(handle.node); handle.node.querySelector<HTMLButtonElement>(".x2many-detail-add")!.click(); await Promise.all(jobs);
  expect(reports).toEqual([]);
  const dialog = document.querySelector<HTMLDialogElement>("dialog")!; expect(dialog).not.toBeNull();
  expect(dialog.querySelectorAll('[name="title"]')).toHaveLength(2);
  for (const input of dialog.querySelectorAll<HTMLInputElement>('[name="title"]')) expect(input.placeholder).toBe("");
  for (const name of ["title", "date", "contact"]) expect(dialog.querySelector<HTMLInputElement>(`[name="${name}"]`)!.placeholder).toBe("");
  expect(dialog.querySelector<HTMLSelectElement>('[name="choice"]')!.options[0]!.textContent).toBe("");
  [...dialog.querySelectorAll("button")].find(button => button.textContent === "Discard")!.click(); handle.dispose(); messages.dispose();
});

/// (partial: embedded x2many columns mask password values like the main list, lead r1 M5)
test("x2many password columns never show the stored secret", () => {
  const token = field("api_token", "char", { label: "Token", widget: "password" });
  const flagged = field("pin", "char", { label: "PIN", options: { password: true } });
  const secretView: Subview = { ...subview, list: [title, token, flagged], fields: new Map([[title.name, title], [token.name, token], [flagged.name, flagged]]) };
  const { node } = render([{ id: 1, title: "Kept", api_token: "s3cr3t-token", pin: "4321" }, { id: 2, title: "Empty", api_token: false, pin: "" }], vi.fn(), rpcWith(() => ({})), field("book_ids", "one2many", { label: "Books", relation: "library.book", relationField: "author_id", subview: secretView }));
  expect(node.textContent).not.toContain("s3cr3t-token");
  expect(node.textContent).not.toContain("4321");
  const rows = [...node.querySelectorAll("tr.x2many-row")].map(row => [...row.querySelectorAll("td")].slice(0, 3).map(cell => cell.textContent));
  expect(rows).toEqual([["Kept", "••••••••", "••••••••"], ["Empty", "", ""]]);
});

/// (partial: a quick-created tag with color_field renders without colour instead of throwing, lead r1 M6)
test("quick-created tags carry an empty colour and render again without error", async () => {
  const rpc = rpcWith(path => path.endsWith("name_create") ? [12, "Urgent"] : []);
  const tags = field("tag_ids", "many2many", { label: "Tags", relation: "library.tag", widget: "many2many_tags", options: { color_field: { model: "library.tag", name: "color" } } });
  const changed = vi.fn();
  const control = createFieldControl({ field: tags, value: [{ id: 3, display_name: "Blue", color: 4 }], rpc, context: {}, change: changed, run, editor: relationEnvironment() });
  document.body.append(control.node);
  const input = control.node.querySelector<HTMLInputElement>("input.many2many-input")!;
  input.value = "Urgent"; input.dispatchEvent(new Event("input"));
  await vi.waitFor(() => expect([...document.querySelectorAll("[role=option]")].at(-1)?.textContent).toBe('Create "Urgent"'));
  await Promise.all(jobs);
  [...document.querySelectorAll<HTMLElement>("[role=option]:not([aria-disabled=true])")].at(-1)!.click();
  await Promise.all(jobs);
  expect(changed).toHaveBeenLastCalledWith([{ id: 3, display_name: "Blue", color: 4 }, { id: 12, display_name: "Urgent", color: false }]);
  control.dispose();
  const again = createFieldControl({ field: tags, value: changed.mock.lastCall![0], rpc, context: {}, change: vi.fn(), run, editor: relationEnvironment() });
  document.body.append(again.node);
  const chips = [...again.node.querySelectorAll<HTMLElement>(".relation-chip")];
  expect(chips.map(chip => [chip.textContent?.includes("Urgent") ? "Urgent" : "Blue", chip.dataset["tagColor"] ?? null])).toEqual([["Blue", "4"], ["Urgent", null]]);
  again.dispose();
});

/// (partial: search_threshold is the minimum typed length before a relation search, lead r1 M3)
test("relation search waits for search_threshold characters and keeps the normal result count", async () => {
  const calls: { path: string; body: Record<string, unknown> }[] = [];
  const rpc = rpcWith(() => [{ id: 5, display_name: "Science Fiction" }], calls);
  const genres = field("genre_ids", "many2many", { label: "Genres", relation: "library.genre", widget: "many2many_tags", options: { search_threshold: 3, no_create: true } });
  const control = createFieldControl({ field: genres, value: [], rpc, context: {}, change: vi.fn(), run, editor: relationEnvironment() });
  document.body.append(control.node);
  const input = control.node.querySelector<HTMLInputElement>("input.many2many-input")!;
  input.value = "sc"; input.dispatchEvent(new Event("input"));
  await vi.waitFor(() => expect([...document.querySelectorAll("[role=option],[role=status]")].map(n => n.textContent)).toContain("Start typing 1 more character…"));
  expect(calls.filter(call => call.path.endsWith("web_name_search"))).toHaveLength(0);
  input.value = "sci"; input.dispatchEvent(new Event("input"));
  await vi.waitFor(() => expect(calls.filter(call => call.path.endsWith("web_name_search"))).toHaveLength(1));
  await Promise.all(jobs);
  expect(calls.find(call => call.path.endsWith("web_name_search"))!.body["limit"]).toBe(8);
  control.dispose();
});

/// (partial: an existing line dialog is titled with the relation field label, never the line identity)
test("existing line dialogs are titled Open: <field label> even when the line has only a technical name", async () => {
  const handle = render([{ id: 18, display_name: "sample_library.loan,18", title: "Dune" }]);
  handle.node.querySelector<HTMLElement>(".x2many-open-form")!.click();
  await Promise.all(jobs);
  const dialog = document.querySelector<HTMLDialogElement>("dialog.x2many-dialog")!;
  expect(dialog.querySelector("h2")!.textContent).toBe("Open: Books");
  expect(dialog.querySelector("h2")!.textContent).not.toContain("sample_library.loan");
});

test("a line dialog shares the dialog anatomy: header with a close button, large size, primary action last", async () => {
  const handle = render([{ id: 18, display_name: "sample_library.loan,18", title: "Dune" }]);
  handle.node.querySelector<HTMLElement>(".x2many-open-form")!.click();
  await Promise.all(jobs);
  const dialog = document.querySelector<HTMLDialogElement>("dialog.x2many-dialog")!;
  expect(dialog.dataset["size"]).toBe("lg");
  const close = dialog.querySelector<HTMLButtonElement>(".message-dialog-header .message-dialog-close")!;
  expect(close.getAttribute("aria-label")).toBe("Close");
  expect(dialog.querySelector(".message-dialog-body form")).not.toBeNull();
  const labels = [...dialog.querySelectorAll(".message-dialog-footer button")].map(item => item.textContent?.trim());
  expect(labels.at(-1)).toBe("Save & Close");
  close.click();
  expect(document.querySelector("dialog.x2many-dialog")).toBeNull();
});

test("embedded list cells use the comodel's list widgets: a colour swatch instead of the hex code", async () => {
  const cover = field("cover_color", "char", { label: "Cover Color", widget: "color" });
  const available = field("available", "boolean", { label: "Available" });
  const view: Subview = { ...subview, list: [title, cover, available], fields: new Map([[title.name, title], [cover.name, cover], [available.name, available], [year.name, year], [author.name, author]]) };
  const { node } = render([{ id: 1, title: "Bumi Manusia", cover_color: "#562424", available: true }], vi.fn(), rpcWith(() => ({})),
    field("book_ids", "one2many", { label: "Books", relation: "library.book", relationField: "author_id", subview: view }));
  const cells = [...node.querySelectorAll<HTMLTableCellElement>("tr.x2many-row td")];
  expect(cells[1]!.textContent).toBe("");
  const swatch = cells[1]!.querySelector<HTMLElement>(".field-color-swatch")!;
  expect(swatch.getAttribute("aria-label")).toBe("Cover Color: #562424");
  expect(swatch.style.backgroundColor).not.toBe("");
  expect(cells[2]!.classList.contains("x2many-boolean")).toBe(true);
  expect([...node.querySelectorAll("th")].map(th => th.className)).toEqual(["x2many-column", "x2many-column", "x2many-boolean x2many-column", "x2many-actions"]);
  // A click on a widget cell enters inline edit mode; Open form still opens the line dialog.
  swatch.click();
  expect(node.querySelector("tr.x2many-row-editing")).not.toBeNull();
  node.querySelector<HTMLButtonElement>(".x2many-open-form")!.click();
  await Promise.all(jobs);
  expect(document.querySelector("dialog.x2many-dialog h2")!.textContent).toBe("Open: Books");
  expect(reports).toEqual([]);
});

test("one2many nolabel option suppresses caption while preserving aria-label", () => {
  const withLabel = books();
  const withoutLabel = { ...books(), options: { nolabel: true } };
  const h1 = render([], vi.fn(), rpcWith(() => ({})), withLabel);
  expect(h1.node.querySelector(".x2many-caption")?.textContent).toBe("Books");
  expect(h1.node.getAttribute("aria-labelledby")).not.toBeNull();

  const h2 = render([], vi.fn(), rpcWith(() => ({})), withoutLabel);
  expect(h2.node.querySelector(".x2many-caption")).toBeNull();
  expect(h2.node.getAttribute("aria-label")).toBe("Books");
});

test("openLine evaluates field context against parent record values and passes to default_get", async () => {
  const calls: { path: string; body: Record<string, unknown> }[] = [];
  const rpc = rpcWith(() => ({ title: "Defaulted Child" }), calls);
  const contextDoc = {
    schema: 1,
    nodes: [
      { kind: "literal", value: { kind: "str", value: "default_parent_id" } },
      { kind: "name", name: "id" },
      { kind: "dict", items: [[0, 1]] }
    ]
  };
  const contextField = {
    ...books(),
    options: {
      context: contextDoc as unknown as import("../src/client/field-options.js").FieldPresentationOptions["context"]
    }
  };
  const handle = fieldWidgets.get("one2many").render({
    field: contextField,
    value: [],
    values: { id: 42 },
    change: vi.fn(),
    rpc,
    context: { ambient_key: "ambient_val" },
    run,
    report: error => { reports.push(error); }
  });
  document.body.append(handle.node);
  const addBtn = handle.node.querySelector<HTMLButtonElement>("button.x2many-detail-add")!;
  addBtn.click();
  await Promise.all(jobs);

  const defaultGetCall = calls.find(call => call.path.endsWith("default_get"));
  expect(defaultGetCall).toBeDefined();
  expect(defaultGetCall?.body["context"]).toMatchObject({
    ambient_key: "ambient_val",
    default_parent_id: 42
  });
  const dialog = document.querySelector<HTMLDialogElement>("dialog.x2many-dialog")!;
  expect(dialog.querySelector("h2")!.textContent).toBe("Create Books");
});

/// Opening an existing line asks for no defaults, so neither the field's domain nor its context is evaluated.
test("a line opens even when the field domain names a value the line cannot supply", async () => {
  const domainDoc = {
    schema: 1,
    nodes: [
      { kind: "literal", value: { kind: "str", value: "owner_id" } },
      { kind: "literal", value: { kind: "str", value: "=" } },
      { kind: "name", name: "value_nobody_provides" },
      { kind: "tuple", items: [0, 1, 2] },
      { kind: "list", items: [3] }
    ]
  };
  const unusedDomain = { ...books(), options: { domain: domainDoc as unknown as import("../src/client/field-options.js").FieldPresentationOptions["domain"] } };
  const { node } = render([{ id: 4, title: "Foundation", publication_year: 1951 }], vi.fn(), rpcWith(() => ({})), unusedDomain);
  node.querySelector<HTMLElement>(".x2many-open-form")!.click();
  await Promise.all(jobs);
  expect(reports).toEqual([]);
  expect(document.querySelector("dialog.x2many-dialog")).not.toBeNull();
});

/// (partial: widgets of an existing line get the one2many field's context too)
test("an existing line's widgets receive the field context, like a new line's", async () => {
  const seen: Record<string, unknown>[] = [];
  fieldWidgets.add("x1_context_probe", { kinds: ["char"], render: environment => { seen.push(environment.context); return { node: document.createElement("span"), dispose: () => {} }; } });
  const probeTitle = { ...title, readonly: false };
  const probeForm: View = { type: "form", mode: "record", fields: [probeTitle], nodes: [{ kind: "root", children: [{ kind: "sheet", children: [{ kind: "field", field: probeTitle, label: "Title", widget: "x1_context_probe" }] }] }] };
  const probeSubview: Subview = { ...subview, form: probeForm };
  const contextDoc = { schema: 1, nodes: [
    { kind: "literal", value: { kind: "str", value: "default_parent_id" } },
    { kind: "name", name: "id" },
    { kind: "dict", items: [[0, 1]] }
  ] };
  const target = { ...books(), subview: probeSubview, options: { context: contextDoc as unknown as import("../src/client/field-options.js").FieldPresentationOptions["context"] } };
  const handle = fieldWidgets.get("one2many").render({ field: target, value: [{ id: 4, title: "Foundation" }], values: { id: 42 }, change: vi.fn(), rpc: rpcWith(() => ({})), context: { ambient_key: "ambient_val" }, run, report: error => { reports.push(error); } });
  document.body.append(handle.node);
  handle.node.querySelector<HTMLElement>(".x2many-open-form")!.click();
  await Promise.all(jobs);
  expect(reports).toEqual([]);
  expect(seen.at(-1)).toMatchObject({ ambient_key: "ambient_val", default_parent_id: 42 });
});

test("sub-list columns follow the list width rules: a number keeps its content width, the name takes the room", async () => {
  // Its own sub-view, so widths kept by other tests' redraws do not reach this one.
  const target = field("book_ids", "one2many", { label: "Books", relation: "library.book", relationField: "author_id", subview: { ...subview } });
  const { node } = render([{ id: 1, title: "A long book title" }, { id: 2, title: "Short", publication_year: 1990 }], vi.fn(), rpcWith(() => ({})), target);
  const scroller = node.querySelector<HTMLElement>(".x2many-scroll")!, table = node.querySelector<HTMLTableElement>("table.x2many-table")!;
  Object.defineProperty(scroller, "clientWidth", { configurable: true, value: 640 });
  const [titleHead, yearHead] = [...table.tHead!.rows[0]!.cells];
  vi.spyOn(titleHead!, "getBoundingClientRect").mockImplementation(() => ({ width: table.classList.contains("list-auto-layout") ? 200 : 100 } as DOMRect));
  vi.spyOn(yearHead!, "getBoundingClientRect").mockImplementation(() => ({ width: table.classList.contains("list-auto-layout") ? 50 : 100 } as DOMRect));
  await new Promise(resolve => requestAnimationFrame(() => resolve(undefined)));
  // Editable inline sub-lists end with the 68 px actions column (Open form + Remove); the year is fixed at 64 px,
  // and the title (the spare column, no inline width) takes the rest.
  expect([...table.querySelectorAll("col")].map(col => col.style.width)).toEqual(["", "64px", "68px"]);
  expect(table.style.tableLayout).toBe("fixed"); expect(table.style.width).toBe("640px");
  expect(titleHead!.querySelector(".column-resize-handle")).not.toBeNull();
});

const sizedSubList = (lines: unknown[], target: Field, hidden = false): { table: HTMLTableElement; scroller: HTMLElement } => {
  const page = document.createElement("section"); page.hidden = hidden; document.body.append(page);
  const handle = fieldWidgets.get("one2many").render({ field: target, value: lines, change: vi.fn(), rpc: rpcWith(() => ({})), context: {}, run, report: error => { reports.push(error); } });
  page.append(handle.node);
  const scroller = handle.node.querySelector<HTMLElement>(".x2many-scroll")!, table = handle.node.querySelector<HTMLTableElement>("table.x2many-table")!;
  Object.defineProperty(scroller, "clientWidth", { configurable: true, value: 640 });
  const [titleHead, yearHead] = [...table.tHead!.rows[0]!.cells];
  vi.spyOn(titleHead!, "getBoundingClientRect").mockImplementation(() => ({ width: table.classList.contains("list-auto-layout") ? 200 : 100 } as DOMRect));
  vi.spyOn(yearHead!, "getBoundingClientRect").mockImplementation(() => ({ width: table.classList.contains("list-auto-layout") ? (table.querySelector("tbody tr.x2many-row") ? 90 : 30) : 100 } as DOMRect));
  return { table, scroller };
};
const nextFrame = (): Promise<void> => new Promise(resolve => requestAnimationFrame(() => resolve()));

test("a sub-list on a hidden notebook page is measured when the page is shown, not frozen at 0 px", async () => {
  let observed: (() => void) | undefined;
  vi.stubGlobal("ResizeObserver", class { constructor(callback: () => void) { observed = callback; } observe(): void {} disconnect(): void {} });
  try {
    const target = field("book_ids", "one2many", { label: "Books", relation: "library.book", relationField: "author_id", subview: { ...subview } });
    const { table } = sizedSubList([{ id: 1, title: "A", publication_year: 1990 }], target, true);
    await nextFrame();
    // Hidden: nothing measured yet, the watcher is attached.
    expect(table.style.tableLayout).toBe("");
    expect(observed).toBeDefined();
    table.closest("section")!.hidden = false; observed!();
    // Year: its 90 px content, inside its 64 to 140 px rule; the title takes the rest.
    expect([...table.querySelectorAll("col")].map(col => col.style.width)).toEqual(["", "90px", "68px"]);
    expect(table.style.tableLayout).toBe("fixed");
  } finally { vi.unstubAllGlobals(); }
});

test("a sub-list drawn empty measures its columns again once it has lines", async () => {
  const target = field("book_ids", "one2many", { label: "Books", relation: "library.book", relationField: "author_id", subview: { ...subview } });
  const empty = sizedSubList([], target).table;
  await nextFrame();
  // Header only: the year's 30 px label is under its 64 px floor.
  expect([...empty.querySelectorAll("col")].map(col => col.style.width)).toEqual(["", "64px", "68px"]);
  const filled = sizedSubList([{ id: 1, title: "A", publication_year: 1990 }], target).table;
  await nextFrame();
  expect([...filled.querySelectorAll("col")].map(col => col.style.width)).toEqual(["", "90px", "68px"]);
});

test("line column choices survive reopening the field without changing draft lines or another table", () => {
  const change = vi.fn(), value = [{title: "Draft line", publication_year: 2026}];
  const messages = new MessageServices(document.body, error => { throw error; });
  const render = (scope: string) => {
    const h = fieldWidgets.get("one2many").render({field: books(), value, change, rpc: rpcWith(() => ({})),
      context: {}, run, report: error => { throw error; }, messages, columnScope: scope});
    document.body.append(h.node);
    return h;
  };
  const handle = render("test-user-A");
  handle.node.querySelector<HTMLButtonElement>('[aria-label="Choose columns"]')!.click();
  const option = document.querySelector<HTMLInputElement>('.column-choices input')!;
  expect(option.parentElement?.textContent).toContain("Year");
  option.click();
  expect(handle.node.textContent).toContain("Draft line");
  expect(handle.node.textContent).not.toContain("2026");
  expect(change).not.toHaveBeenCalled();
  handle.dispose(); handle.node.remove();
  const reopened = render("test-user-A"), other = render("test-user-B");
  expect(reopened.node.textContent).not.toContain("2026");
  expect(other.node.textContent).toContain("2026");
  reopened.node.querySelector<HTMLButtonElement>('[aria-label="Choose columns"]')!.click();
  document.querySelector<HTMLInputElement>('.column-choices input')!.click();
  expect(reopened.node.textContent).toContain("2026");
  reopened.dispose(); other.dispose(); messages.dispose();
});

test("inline entry loads line defaults, adds an inline row with relation search + Escape cancel, and keeps full form entry", async () => {
  const owner = books();
  const str = (value: string) => ({ kind: "literal" as const, value: { kind: "str" as const, value } });
  owner.options = { context: { schema: 1, nodes: [str("inline_search_field"), str("author_id"), { kind: "dict", items: [[0, 1]] }] } };
  owner.relationField = null;
  owner.subview = { ...subview, list: [author, title, year] };
  const rpc = rpcWith(path => {
    if (path.includes("default_get")) return { title: "New book", publication_year: 2026 };
    if (path.includes("onchange")) return { value: {} };
    return [{ id: 5, display_name: "Ayu" }];
  });
  const change = vi.fn(), messages = new MessageServices(document.body, error => { throw error; });
  const { node, dispose } = fieldWidgets.get("one2many").render({ field: owner, value: [], rpc, change, run, context: {}, messages, report: error => { throw error; } });
  document.body.append(node);
  // 1. Add a line inserts an active inline editing row directly in tbody, and Escape removes an untouched fresh row.
  node.querySelector<HTMLButtonElement>(".x2many-add")!.click();
  await Promise.all(jobs);
  expect(document.querySelector("dialog")).toBeNull();
  const freshRow = node.querySelector<HTMLTableRowElement>("tbody tr.x2many-row-editing")!;
  expect(freshRow).not.toBeNull();
  freshRow.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
  expect(node.querySelector("tbody tr.x2many-row-editing")).toBeNull();
  expect(change).not.toHaveBeenCalled();

  // 2. Add a line again, pick a relation value inline via the cell's combobox (no modal), and verify Search more… is offered.
  node.querySelector<HTMLButtonElement>(".x2many-add")!.click();
  await Promise.all(jobs);
  const input = node.querySelector<HTMLInputElement>("tbody tr.x2many-row-editing [role=combobox]")!;
  await vi.waitFor(() => expect(input).toBe(document.activeElement));
  expect(document.querySelector("dialog")).toBeNull();
  input.click();
  const match = () => [...document.querySelectorAll<HTMLElement>('[role="option"]')].find(option => option.textContent === "Ayu");
  await vi.waitFor(() => expect(match()).toBeDefined());
  expect([...document.querySelectorAll<HTMLElement>('[role="option"]')].some(option => option.textContent === "Search more…")).toBe(true);
  match()!.click();
  await vi.waitFor(() => expect(change).toHaveBeenLastCalledWith([expect.objectContaining({ author_id: { id: 5, display_name: "Ayu" }, title: "New book", publication_year: 2026 })]));
  node.querySelector<HTMLButtonElement>(".x2many-detail-add")!.click();
  await Promise.all(jobs);
  expect(document.querySelector("dialog[open]")).not.toBeNull();
  dispose(); messages.dispose();
});

test("a new inline row names the relation that its defaults give as an id", async () => {
  const owner = books();
  owner.relationField = null;
  owner.subview = { ...subview, list: [title, author] };
  const rpc = rpcWith(path => path.endsWith("/default_get") ? { title: "", author_id: 5 } : { value: { title: "", author_id: { id: 5, display_name: "Ayu" } } });
  const change = vi.fn(), messages = new MessageServices(document.body, error => { throw error; });
  const { node, dispose } = fieldWidgets.get("one2many").render({ field: owner, value: [], rpc, change, run, context: {}, messages, report: error => { throw error; } });
  document.body.append(node);
  node.querySelector<HTMLButtonElement>(".x2many-add")!.click();
  await Promise.all(jobs);
  expect(node.querySelector<HTMLInputElement>('tbody tr.x2many-row-editing td[data-column="author_id"] input')!.value).toBe("Ayu");
  dispose(); messages.dispose();
});

test("a new inline row without an amount offers a relation whose domain reads the amount", async () => {
  const str = (value: string) => ({ kind: "literal" as const, value: { kind: "str" as const, value } });
  const zero = { kind: "literal" as const, value: { kind: "int" as const, value: "0" } };
  const amount = field("amount", "float", { label: "Amount" });
  // [('batch_type', '=', 'inbound' if (amount or 0) > 0 else 'outbound')], as on a bank statement line
  const batch = field("matched_batch_id", "many2one", { label: "Batch", relation: "account.batch.payment", options: { domain: { schema: 1, nodes: [
    str("batch_type"), str("="), { kind: "name", name: "amount" }, zero, { kind: "bool_op", op: "or", values: [2, 3] },
    zero, { kind: "compare", left: 4, ops: ["gt"], comparators: [5] }, str("inbound"), str("outbound"),
    { kind: "if_exp", test: 6, body: 7, orelse: 8 }, { kind: "tuple", items: [0, 1, 9] }, { kind: "list", items: [10] }
  ] } } });
  const form: View = { ...formView, fields: [title, amount, batch], nodes: [{ kind: "root", children: [{ kind: "sheet", children: [
    { kind: "field", field: title, label: "Title", widget: "char" },
    { kind: "field", field: amount, label: "Amount", widget: "float" },
    { kind: "field", field: batch, label: "Batch", widget: "many2one" }
  ] }] }] };
  const owner = books();
  owner.relationField = null;
  owner.subview = { ...subview, list: [title, batch], form, fields: new Map([[title.name, title], [amount.name, amount], [batch.name, batch]]) };
  const calls: { path: string; body: Record<string, unknown> }[] = [];
  const rpc = rpcWith(path => path.endsWith("/default_get") ? { title: "" } : path.endsWith("/web_name_search") ? [] : { value: {} }, calls);
  const messages = new MessageServices(document.body, error => { throw error; });
  const { node, dispose } = fieldWidgets.get("one2many").render({ field: owner, value: [], rpc, change: vi.fn(), run, context: {}, messages, report: error => { throw error; } });
  document.body.append(node);
  node.querySelector<HTMLButtonElement>(".x2many-add")!.click();
  await Promise.all(jobs);
  node.querySelector<HTMLInputElement>('tbody tr.x2many-row-editing td[data-column="matched_batch_id"] input')!.click();
  await vi.waitFor(() => expect(calls.find(call => call.path.endsWith("/web_name_search"))?.body["domain"]).toEqual([["batch_type", "=", "outbound"]]));
  dispose(); messages.dispose();
});

test("an inline row keeps field help as the control's description and the cell tooltip, not as text in the row", async () => {
  const help = "Blocks are placed left to right, top to bottom in this order.";
  const helped = { ...title, options: { help } };
  const owner = books();
  owner.relationField = null;
  const form: View = { ...formView, fields: [helped, year, author], nodes: [{ kind: "root", children: [{ kind: "sheet", children: [
    { kind: "field", field: helped, label: "Title", widget: "char" },
    { kind: "field", field: year, label: "Year", widget: "integer" },
    { kind: "field", field: author, label: "Author", widget: "many2one" }
  ] }] }] };
  owner.subview = { ...subview, list: [helped, year], form, fields: new Map([[helped.name, helped], [year.name, year], [author.name, author]]) };
  const rpc = rpcWith(path => path.includes("default_get") ? { title: "", publication_year: 2026 } : { value: {} });
  const messages = new MessageServices(document.body, error => { throw error; });
  const { node, dispose } = fieldWidgets.get("one2many").render({ field: owner, value: [], rpc, change: vi.fn(), run, context: {}, messages, report: error => { throw error; } });
  document.body.append(node);
  node.querySelector<HTMLButtonElement>(".x2many-add")!.click();
  await Promise.all(jobs);
  const cell = node.querySelector<HTMLTableCellElement>("tbody tr.x2many-row-editing td.x2many-cell-editing")!;
  const detail = cell.querySelector<HTMLElement>(".field-help")!;
  expect(detail.textContent).toBe(help);
  expect(cell.querySelector("input")!.getAttribute("aria-describedby")).toBe(detail.id);
  expect(cell.title).toBe(help);
  dispose(); messages.dispose();
});

test("line dialog runs live onchange with virtual parent values before Save & Close", async () => {
  const calls: { path: string; body: Record<string, unknown> }[] = [];
  const product = field("product_id", "many2one", { label: "Product", relation: "product.product" });
  const qty = field("product_uom_qty", "float", { label: "Quantity" });
  const subtotal = field("price_subtotal", "float", { label: "Subtotal", readonly: true });
  const orderRef = field("order_id", "many2one", { label: "Order", relation: "sale.order" });
  const lineForm: View = {
    type: "form", mode: "record", fields: [product, title, qty, subtotal, orderRef],
    nodes: [{ kind: "root", children: [{ kind: "sheet", children: [
      { kind: "field", field: product, label: "Product", widget: "many2one" },
      { kind: "field", field: title, label: "Title", widget: "char" },
      { kind: "field", field: qty, label: "Quantity", widget: "float" },
      { kind: "field", field: subtotal, label: "Subtotal", widget: "float" }
    ] }] }]
  };
  const orderLine = field("order_line", "one2many", {
    label: "Order Lines", relation: "sale.order.line", relationField: "order_id",
    subview: { model: "sale.order.line", list: [product, title, qty, subtotal], form: lineForm, fields: new Map([[product.name, product], [title.name, title], [qty.name, qty], [subtotal.name, subtotal], [orderRef.name, orderRef]]) }
  });
  const partnerField = field("partner_id", "many2one", { label: "Customer", relation: "res.partner" });
  const rpc = rpcWith((path, body) => {
    if (path.endsWith("/default_get")) return { product_uom_qty: 1 };
    if (path.endsWith("/web_name_search")) return [{ id: 7, display_name: "Desk" }];
    if (path.endsWith("/onchange")) {
      const names = body["field_names"] as string[];
      if (names.length === 0) return { value: { product_uom_qty: 1, price_subtotal: 0 } };
      if (names.includes("product_id")) return { value: { title: "Desk", price_subtotal: 250 } };
      if (names.includes("product_uom_qty")) return { value: { price_subtotal: Number((body["values"] as Record<string, unknown>)["product_uom_qty"]) * 250 } };
    }
    return {};
  }, calls);
  const change = vi.fn(), messages = new MessageServices(document.body, error => { reports.push(error); });
  const handle = fieldWidgets.get("one2many").render({
    field: orderLine, model: "sale.order", fields: [partnerField, orderLine],
    values: { partner_id: { id: 12, display_name: "Acme" }, order_line: [] },
    value: [], change, rpc, context: {}, messages, run, report: error => { reports.push(error); }
  });
  document.body.append(handle.node);
  handle.node.querySelector<HTMLButtonElement>(".x2many-detail-add")!.click();
  await Promise.all(jobs);
  const initialCall = calls.find(c => c.path.endsWith("sale.order.line/onchange") && (c.body["field_names"] as string[]).length === 0);
  expect(initialCall?.body["values"]).toMatchObject({ product_uom_qty: 1, order_id: { id: false, partner_id: 12 } });
  const dialog = document.querySelector<HTMLDialogElement>("dialog.x2many-dialog")!;
  const qtyInput = dialog.querySelector<HTMLInputElement>('input[name="product_uom_qty"]')!;
  qtyInput.value = "3"; qtyInput.dispatchEvent(new Event("change"));
  await vi.waitFor(() => expect(dialog.textContent).toContain("750"));
  const titleInput = dialog.querySelector<HTMLInputElement>('input[name="title"]')!;
  titleInput.value = "Desk"; titleInput.dispatchEvent(new Event("change"));
  [...dialog.querySelectorAll("button")].find(b => b.textContent === "Save & Close")!.click();
  await vi.waitFor(() => expect(change).toHaveBeenCalledOnce());
  expect(change.mock.calls[0]?.[0]).toEqual([expect.objectContaining({ title: "Desk", product_uom_qty: 3, price_subtotal: 750 })]);
  handle.dispose(); messages.dispose();
});

test("inline product pick runs line onchange to auto-fill derived fields inline without opening a modal", async () => {
  const str = (value: string) => ({ kind: "literal" as const, value: { kind: "str" as const, value } });
  const owner = books();
  owner.options = { context: { schema: 1, nodes: [str("inline_search_field"), str("author_id"), { kind: "dict", items: [[0, 1]] }] } };
  owner.relationField = null;
  owner.subview = { ...subview, list: [author, title, year] };
  const rpc = rpcWith((path, body) => {
    if (path.endsWith("/default_get")) return { publication_year: 2026 };
    if (path.endsWith("/onchange") && (body["field_names"] as string[]).includes("author_id")) return { value: { title: "Auto-filled Title" } };
    return [{ id: 5, display_name: "Ayu" }];
  });
  const change = vi.fn(), messages = new MessageServices(document.body, error => { throw error; });
  const { node, dispose } = fieldWidgets.get("one2many").render({ field: owner, value: [], rpc, change, run, context: {}, messages, report: error => { throw error; } });
  document.body.append(node);
  node.querySelector<HTMLButtonElement>(".x2many-add")!.click();
  await Promise.all(jobs);
  const input = node.querySelector<HTMLInputElement>("tbody tr.x2many-row-editing [role=combobox]")!;
  input.click();
  const match = () => [...document.querySelectorAll<HTMLElement>('[role="option"]')].find(option => option.textContent === "Ayu");
  await vi.waitFor(() => expect(match()).toBeDefined());
  match()!.click();
  await vi.waitFor(() => expect(change).toHaveBeenLastCalledWith([expect.objectContaining({ author_id: { id: 5, display_name: "Ayu" }, title: "Auto-filled Title", publication_year: 2026 })]));
  expect(document.querySelector("dialog")).toBeNull();
  dispose(); messages.dispose();
});

test("line dialog recovers after a failed onchange and preserves newer local edits", async () => {
  let failOnce = true;
  let resolveSlow!: (v: unknown) => void;
  const qty = field("product_uom_qty", "float", { label: "Quantity" });
  const subtotal = field("price_subtotal", "float", { label: "Subtotal", readonly: true });
  const lineForm: View = {
    type: "form", mode: "record", fields: [title, qty, subtotal],
    nodes: [{ kind: "root", children: [{ kind: "sheet", children: [
      { kind: "field", field: title, label: "Title", widget: "char" },
      { kind: "field", field: qty, label: "Quantity", widget: "float" },
      { kind: "field", field: subtotal, label: "Subtotal", widget: "float" }
    ] }] }]
  };
  const owner = field("order_line", "one2many", {
    label: "Order Lines", relation: "sale.order.line", relationField: null,
    subview: { model: "sale.order.line", list: [title, qty, subtotal], form: lineForm, fields: new Map([[title.name, title], [qty.name, qty], [subtotal.name, subtotal]]) }
  });
  const rpc = new RpcClient(async (input, init) => {
    const path = String(input);
    const body = JSON.parse(String(init?.body ?? "{}")) as Record<string, unknown>;
    let data: unknown = {};
    if (path.endsWith("/default_get")) data = { product_uom_qty: 1 };
    else if (path.endsWith("/onchange")) {
      const names = body["field_names"] as string[];
      if (names.length === 0) data = { value: { product_uom_qty: 1, price_subtotal: 0 } };
      else if (failOnce) { failOnce = false; throw new Error("temporary network error"); }
      else if (names.includes("product_uom_qty")) {
        data = await new Promise(resolve => { resolveSlow = resolve; });
      } else data = { value: {} };
    }
    return new Response(JSON.stringify(data), { status: 200, headers: { "content-type": "application/json" } });
  }, () => {});
  const localRun = (job: () => Promise<void>): void => { jobs.push(job().catch(error => { reports.push(error); })); };
  const change = vi.fn(), messages = new MessageServices(document.body, error => { reports.push(error); });
  const handle = fieldWidgets.get("one2many").render({
    field: owner, model: "sale.order", fields: [owner],
    values: { order_line: [] }, value: [], change, rpc, context: {}, messages, run: localRun,
    report: error => { reports.push(error); }
  });
  document.body.append(handle.node);
  handle.node.querySelector<HTMLButtonElement>(".x2many-detail-add")!.click();
  await Promise.all(jobs);
  const dialog = document.querySelector<HTMLDialogElement>("dialog.x2many-dialog")!;
  // 1. Trigger failing onchange — must clear pendingChange so Save & Close does not wedge.
  const qtyInput = dialog.querySelector<HTMLInputElement>('input[name="product_uom_qty"]')!;
  qtyInput.value = "2"; qtyInput.dispatchEvent(new Event("change"));
  await vi.waitFor(() => expect(reports.length).toBeGreaterThan(0));
  reports.length = 0;
  // 2. Trigger slow onchange for qty, then immediately edit title locally before slow onchange resolves.
  const qtyInput2 = dialog.querySelector<HTMLInputElement>('input[name="product_uom_qty"]')!;
  qtyInput2.value = "3"; qtyInput2.dispatchEvent(new Event("change"));
  const titleInput = dialog.querySelector<HTMLInputElement>('input[name="title"]')!;
  titleInput.value = "User Custom Title"; titleInput.dispatchEvent(new Event("change"));
  await vi.waitFor(() => expect(resolveSlow).toBeDefined());
  resolveSlow({ value: { title: "Stale Server Title", price_subtotal: 300 } });
  [...dialog.querySelectorAll("button")].find(b => b.textContent === "Save & Close")!.click();
  await vi.waitFor(() => expect(change).toHaveBeenCalledOnce());
  expect(change.mock.calls[0]?.[0]).toEqual([expect.objectContaining({ title: "User Custom Title", product_uom_qty: 3, price_subtotal: 300 })]);
  handle.dispose(); messages.dispose();
});

test.each(["empty", "echo", "derived"] as const)("reviewer autocomplete survives a %s line onchange inside its modal", async response => {
  const reviewers = field("user_ids", "many2many", { label: "Users", relation: "res.users", required: true, options: { no_create: true } });
  const fields = [title, year, reviewers];
  const owner = {
    ...books(), relationField: null,
    subview: {
      ...subview, list: [title, year], fields: new Map(fields.map(candidate => [candidate.name, candidate])),
      form: { ...formView, fields, nodes: [{ kind: "root" as const, children: [{ kind: "sheet" as const,
        children: fields.map(candidate => ({ kind: "field" as const, field: candidate, label: candidate.label, widget: candidate === reviewers ? "many2many_tags" : candidate.kind })),
      }] }] },
    },
  };
  let finishChange!: () => void;
  const pendingChange = new Promise<void>(resolve => { finishChange = resolve; });
  const change = vi.fn();
  const rpc = new RpcClient(async (input, init) => {
    const path = String(input), body = JSON.parse(String(init?.body));
    let value: unknown = {};
    if (path.endsWith("/web_name_search")) {
      value = body.name === "Riv" ? [{ id: 8, display_name: "Riley Rivera" }] : [];
    } else if (path.endsWith("/onchange")) {
      value = { value: {} };
      if (body.field_names.includes("title")) {
        await pendingChange;
        value = { value: response === "derived" ? { publication_year: 2027 }
          : response === "echo" ? { title: body.values.title } : {} };
      }
    } else if (path.endsWith("/default_get")) value = { publication_year: 2026 };
    return new Response(JSON.stringify(value), { headers: { "Content-Type": "application/json" } });
  }, () => {});
  const shown = new Set<HTMLElement>();
  const showDescriptor = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "showPopover");
  const hideDescriptor = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "hidePopover");
  Object.defineProperty(HTMLElement.prototype, "showPopover", { configurable: true, value(this: HTMLElement) { shown.add(this); } });
  Object.defineProperty(HTMLElement.prototype, "hidePopover", { configurable: true, value(this: HTMLElement) { shown.delete(this); } });
  if (!globalThis.CSS?.escape) vi.stubGlobal("CSS", { escape: (name: string) => name });
  const messages = new MessageServices(document.body, error => { reports.push(error); });
  const handle = fieldWidgets.get("one2many").render({ field: owner, value: [], rpc, change, run, context: {}, messages, report: error => { reports.push(error); } });
  try {
    document.body.append(handle.node);
    handle.node.querySelector<HTMLButtonElement>(".x2many-detail-add")!.click();
    await Promise.all(jobs);
    const dialog = document.querySelector<HTMLDialogElement>("dialog.x2many-dialog")!;
    const stepName = dialog.querySelector<HTMLInputElement>('input[name="title"]')!;
    const input = () => dialog.querySelector<HTMLInputElement>('input[name="user_ids"]')!;
    const first = input();
    stepName.focus();
    stepName.value = "Review stage";
    stepName.dispatchEvent(new Event("change"));
    expect(input()).toBe(first);
    first.focus();
    first.value = "Riv";
    first.dispatchEvent(new Event("input"));
    const suggestion = () => dialog.querySelector<HTMLElement>('[role="option"]:not([aria-disabled="true"])');
    // The names are looked up with the values that the server computes from the title.
    await vi.waitFor(() => expect(first.getAttribute("aria-busy")).toBe("true"));
    expect(suggestion()).toBeNull();

    finishChange();
    await vi.waitFor(() => expect(suggestion()?.textContent).toBe("Riley Rivera"));
    expect(shown.has(suggestion()!.closest<HTMLElement>("[popover=manual]")!)).toBe(true);
    await Promise.all(jobs);
    expect(input()).toBe(first);
    expect(input().value).toBe("Riv");
    expect(document.activeElement).toBe(input());
    if (response === "echo") suggestion()!.click();
    else {
      input().dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true, cancelable: true }));
      expect(input().getAttribute("aria-activedescendant")).toBe(suggestion()!.id);
      const select = new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true });
      input().dispatchEvent(select);
      expect(select.defaultPrevented).toBe(true);
    }
    expect(dialog.querySelector(".relation-chip-name")?.textContent).toBe("Riley Rivera");
    expect(input().value).toBe("");
    expect(input().validity.valid).toBe(true);
    if (response === "derived") await vi.waitFor(() => expect(dialog.querySelector<HTMLInputElement>('input[name="publication_year"]')?.value).toBe("2027"));
    [...dialog.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent === "Save & Close")!.click();
    await vi.waitFor(() => expect(change).toHaveBeenCalledWith([
      expect.objectContaining({ title: "Review stage", user_ids: [{ id: 8, display_name: "Riley Rivera" }] }),
    ]));
    expect(shown.size).toBe(0);
    expect(reports).toEqual([]);
  } finally {
    finishChange();
    handle.dispose();
    messages.dispose();
    if (showDescriptor) Object.defineProperty(HTMLElement.prototype, "showPopover", showDescriptor); else Reflect.deleteProperty(HTMLElement.prototype, "showPopover");
    if (hideDescriptor) Object.defineProperty(HTMLElement.prototype, "hidePopover", hideDescriptor); else Reflect.deleteProperty(HTMLElement.prototype, "hidePopover");
    vi.unstubAllGlobals();
  }
});

test("embedded list hides conditional cells and omits a column when no line can show it", async () => {
  const { decodeAst, parseBoundedJson } = await import("../../../../web/packages/expr/src/index.js");
  const hidden = field("hidden", "boolean", { invisible: true });
  const expression = decodeAst(parseBoundedJson('{"schema":1,"nodes":[{"kind":"name","name":"hidden"}]}'));
  const optional = field("dimension", "char", { modifiers: { readonly: null, required: null, invisible: expression } });
  const columns = [title, hidden, optional];
  const target = { ...books(), readonly: true, subview: { ...subview, list: columns, fields: new Map(columns.map(f => [f.name, f])) } };
  const render = (rows: object[]) => fieldWidgets.get("one2many").render({ field: target, value: rows, change: vi.fn(), rpc: rpcWith(() => []), context: {}, run, report: e => { throw e; } });
  const first = { id: 1, title: "A", hidden: true, dimension: "PRIVATE" };
  const onlyHidden = render([first]);
  expect(onlyHidden.node.querySelector("thead")?.textContent).not.toContain("dimension");
  onlyHidden.dispose();
  const mixed = render([first, { id: 2, title: "B", hidden: false, dimension: "Ops" }]);
  expect(mixed.node.querySelector("thead")?.textContent).toContain("dimension");
  expect(mixed.node.textContent).toContain("Ops");
  expect(mixed.node.textContent).not.toContain("PRIVATE");
  mixed.dispose();
});

test("line dialog renders form views containing web_ribbon and html draft widgets (e.g. project.task subtasks)", async () => {
  const { decodeAst, parseBoundedJson } = await import("../../../../web/packages/expr/src/index.js");
  const active = field("active", "boolean", { invisible: true });
  const description = field("description", "html", { label: "Description" });
  const invisibleWhenActive = decodeAst(parseBoundedJson('{"schema":1,"nodes":[{"kind":"name","name":"active"}]}'));
  const fields = [title, description, active];
  const subtaskOwner = {
    ...books(),
    label: "Subtasks",
    relationField: null,
    subview: {
      ...subview,
      list: [title],
      fields: new Map(fields.map(f => [f.name, f])),
      form: {
        ...formView,
        fields,
        nodes: [{
          kind: "root" as const,
          children: [{
            kind: "sheet" as const,
            children: [
              { kind: "ribbon" as const, text: "Archived", background: "danger" as const, invisible: invisibleWhenActive },
              { kind: "field" as const, field: title, label: "Title", widget: "char" },
              { kind: "field" as const, field: description, label: "Description", widget: "html" },
              { kind: "field" as const, field: active, label: "Active", widget: "boolean" },
            ],
          }],
        }],
      },
    },
  };
  const change = vi.fn();
  const rpc = new RpcClient(async input => {
    const path = String(input);
    const body = path.endsWith("/default_get") ? { active: true, description: false } : { value: {} };
    return new Response(JSON.stringify(body), { headers: { "Content-Type": "application/json" } });
  }, () => {});
  const messages = new MessageServices(document.body, error => { reports.push(error); });
  const handle = fieldWidgets.get("one2many").render({
    field: subtaskOwner,
    value: [{ id: 10, title: "Archived subtask", description: "<p>Old notes</p>", active: false }],
    rpc,
    change,
    run,
    context: {},
    messages,
    report: error => { reports.push(error); },
  });
  try {
    document.body.append(handle.node);
    // 1. Creating a new active subtask via Open line form opens without throwing, renders the html editor, and keeps the Archived ribbon hidden.
    handle.node.querySelector<HTMLButtonElement>(".x2many-detail-add")!.click();
    await Promise.all(jobs);
    let dialog = document.querySelector<HTMLDialogElement>("dialog.x2many-dialog")!;
    expect(dialog).not.toBeNull();
    expect(dialog.querySelector(".message-ribbon")).toBeNull();
    expect(dialog.querySelector(".html-field")).not.toBeNull();
    const input = dialog.querySelector<HTMLInputElement>('input[name="title"]')!;
    input.value = "Draft wireframes";
    input.dispatchEvent(new Event("change"));
    const surface = dialog.querySelector<HTMLElement>('.html-field [contenteditable="true"]')!;
    surface.innerHTML = "<p>Subtask checklist</p>";
    surface.dispatchEvent(new Event("input", { bubbles: true }));
    [...dialog.querySelectorAll<HTMLButtonElement>("button")].find(b => b.textContent === "Save & Close")!.click();
    await vi.waitFor(() => expect(change).toHaveBeenCalledOnce());
    expect(change.mock.calls[0]?.[0]).toEqual([
      expect.objectContaining({ id: 10, title: "Archived subtask", active: false }),
      expect.objectContaining({ title: "Draft wireframes", description: "<p>Subtask checklist</p>", active: true }),
    ]);

    // 2. Opening an archived subtask via Open form shows both the Archived ribbon and its HTML description inside the dialog.
    handle.node.querySelector<HTMLButtonElement>(".x2many-open-form")!.click();
    await Promise.all(jobs);
    dialog = document.querySelector<HTMLDialogElement>("dialog.x2many-dialog")!;
    expect(dialog.querySelector(".message-ribbon")?.textContent).toBe("Archived");
    expect(dialog.querySelector(".html-field")?.textContent).toContain("Old notes");
    [...dialog.querySelectorAll<HTMLButtonElement>("button")].find(b => b.textContent === "Discard")!.click();
    expect(reports).toEqual([]);
  } finally {
    handle.dispose();
    messages.dispose();
  }
});

test("opening a readonly one2many row evaluates modifiers that reference the inverse relationField (e.g. documents_project)", async () => {
  const { decodeAst, parseBoundedJson } = await import("../../../../web/packages/expr/src/index.js");
  const sourceProject = field("source_project_id", "many2one", {
    label: "Project",
    relation: "project.project",
    modifiers: {
      readonly: decodeAst(parseBoundedJson('{"schema":1,"nodes":[{"kind":"name","name":"source_project_id"}]}')),
      required: null,
      invisible: null,
    },
  });
  const fields = [title, sourceProject];
  const docsOwner = {
    ...books(),
    name: "managed_document_ids",
    label: "Documents",
    readonly: true,
    relationField: "source_project_id",
    subview: {
      ...subview,
      list: [title],
      fields: new Map(fields.map(f => [f.name, f])),
      form: {
        ...formView,
        fields,
        nodes: [{
          kind: "root" as const,
          children: [{
            kind: "sheet" as const,
            children: [
              { kind: "field" as const, field: title, label: "Name", widget: "char" },
              { kind: "field" as const, field: sourceProject, label: "Project", widget: "many2one" },
            ],
          }],
        }],
      },
    },
  };
  const messages = new MessageServices(document.body, error => { reports.push(error); });
  const handle = fieldWidgets.get("one2many").render({
    field: docsOwner,
    value: [{ id: 42, title: "Demo Guide.pdf", source_project_id: { id: 3, display_name: "Bandung Store" } }],
    rpc: rpcWith(() => []),
    change: vi.fn(),
    run,
    context: {},
    messages,
    report: error => { reports.push(error); },
  });
  try {
    document.body.append(handle.node);
    handle.node.querySelector<HTMLTableRowElement>("tbody tr.x2many-row")!.click();
    await Promise.all(jobs);
    const dialog = document.querySelector<HTMLDialogElement>("dialog.x2many-dialog")!;
    expect(dialog).not.toBeNull();
    expect(dialog.textContent).toContain("Demo Guide.pdf");
    // The inverse relationField itself is omitted from the dialog body while its modifier evaluates without NameError.
    expect(dialog.querySelector('[name="source_project_id"]')).toBeNull();
    dialog.querySelector<HTMLButtonElement>('button[aria-label="Close"]')!.click();
    expect(reports).toEqual([]);
  } finally {
    handle.dispose();
    messages.dispose();
  }
});

test("clicking an existing editable row edits inline without a dialog, merges live onchange across parent rerenders, and exits on Escape", async () => {
  const qty = field("qty", "float", { label: "Quantity" });
  const subtotal = field("subtotal", "float", { label: "Subtotal", readonly: true });
  const fields = [title, qty, subtotal];
  const lineForm: View = {
    type: "form", mode: "record", fields,
    nodes: [{ kind: "root", children: [{ kind: "sheet", children: fields.map(f => ({ kind: "field", field: f, label: f.label, widget: f.kind })) }] }],
  };
  const owner = field("line_ids", "one2many", {
    label: "Lines", relation: "sale.order.line", relationField: null,
    subview: { model: "sale.order.line", list: [title, qty, subtotal], form: lineForm, fields: new Map(fields.map(f => [f.name, f])) },
  });
  let currentLines: Record<string, unknown>[] = [{ id: 11, title: "Desk", qty: 1, subtotal: 250 }];
  const rpc = rpcWith((path, body) => {
    if (path.endsWith("/onchange")) {
      const q = Number((body["values"] as Record<string, unknown>)["qty"] ?? 1);
      return { value: { subtotal: q * 250 } };
    }
    return {};
  });
  const messages = new MessageServices(document.body, error => { reports.push(error); });
  const host = document.createElement("div");
  document.body.append(host);
  let mounted: { node: HTMLElement; dispose: () => void } | undefined;
  const remount = (): void => {
    mounted?.dispose();
    mounted = fieldWidgets.get("one2many").render({
      field: owner, value: currentLines, rpc, context: {}, messages, run,
      report: error => { reports.push(error); },
      change: next => { currentLines = next as Record<string, unknown>[]; remount(); },
    });
    host.replaceChildren(mounted.node);
  };
  try {
    remount();
    // 1. Click the Quantity cell in resting mode -> activates inline editing with zero dialogs.
    host.querySelector<HTMLTableCellElement>('tbody tr td[data-column="qty"]')!.click();
    expect(document.querySelector("dialog")).toBeNull();
    const editingRow = host.querySelector<HTMLTableRowElement>("tbody tr.x2many-row-editing")!;
    expect(editingRow).not.toBeNull();
    // Readonly subtotal stays plain text, never an input.
    expect(editingRow.querySelector('td[data-column="subtotal"] input')).toBeNull();

    // 2. Edit Quantity inline -> triggers parent remount immediately AND merges async onchange subtotal.
    const qtyInput = editingRow.querySelector<HTMLInputElement>('td[data-column="qty"] input')!;
    qtyInput.value = "4";
    qtyInput.dispatchEvent(new Event("change"));
    await vi.waitFor(() => expect(currentLines[0]).toMatchObject({ id: 11, qty: 4, subtotal: 1000 }));
    // Row remains actively editing after parent remount and shows live subtotal 1000.
    expect(host.querySelector("tbody tr.x2many-row-editing td[data-column='subtotal']")?.textContent).toContain("1000");

    // 3. Escape exits inline edit back to crisp resting display while keeping the edited values.
    host.querySelector<HTMLTableRowElement>("tbody tr.x2many-row-editing")!.dispatchEvent(
      new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true })
    );
    expect(host.querySelector("tbody tr.x2many-row-editing")).toBeNull();
    expect(host.querySelector('tbody tr td[data-column="subtotal"]')?.textContent).toContain("1000");
    expect(reports).toEqual([]);
  } finally {
    mounted?.dispose();
    host.remove();
    messages.dispose();
  }
});

/** Two stored lines in a table that edits them in place. */
function twoLines() {
  const { node, change } = render([{ id: 1, title: "First", publication_year: 2020 }, { id: 2, title: "Second", publication_year: 2021 }]);
  const rows = (): HTMLElement[] => [...node.querySelectorAll<HTMLElement>("tbody tr")];
  const cell = (row: number, name: string): HTMLElement => rows()[row]!.querySelector<HTMLElement>(`td[data-column="${name}"]`)!;
  return {
    change, rows, cell, find: (selector: string) => node.querySelector<HTMLElement>(selector)!,
    edited: () => rows().findIndex(row => row.classList.contains("x2many-row-editing")),
    focused: async (row: number, name: string) => {
      await vi.waitFor(() => expect(cell(row, name).contains(document.activeElement)).toBe(true));
      return document.activeElement as HTMLInputElement;
    },
    /** What a press queued runs before the button is released. */
    clickFrom: async (from: HTMLElement, to: HTMLElement) => { press(from, to); await Promise.resolve(); release(to); await Promise.all(jobs); },
  };
}

test("a click on another line opens it at once, and the line left keeps what was typed", async () => {
  const { change, cell, edited, focused, clickFrom } = twoLines();
  cell(0, "title").click();
  const input = await focused(0, "title");
  type(" edition");
  await clickFrom(input, cell(1, "publication_year"));
  expect(edited()).toBe(1);
  await focused(1, "publication_year");
  await vi.waitFor(() => expect(change).toHaveBeenLastCalledWith([expect.objectContaining({ id: 1, title: "First edition" }), expect.objectContaining({ id: 2, title: "Second" })]));
  expect(edited()).toBe(1);
});

test("the buttons of another line work while a line is edited", async () => {
  const { change, rows, cell, edited, focused, clickFrom } = twoLines();
  cell(0, "title").click();
  await clickFrom(await focused(0, "title"), rows()[1]!.querySelector<HTMLElement>(".x2many-open-form")!);
  expect(document.querySelector("dialog[open]")?.textContent).toContain("Open: Books");
  expect(edited()).toBe(-1);
  document.querySelector<HTMLElement>("dialog[open] .message-dialog-header button")!.click();
  cell(0, "title").click();
  await clickFrom(await focused(0, "title"), rows()[1]!.querySelector<HTMLElement>(".x2many-remove")!);
  expect(change).toHaveBeenLastCalledWith([expect.objectContaining({ id: 1 })]);
  expect(rows()).toHaveLength(1);
});

test("a double click opens one line form", async () => {
  const { find } = twoLines();
  for (const opener of [".x2many-open-form", ".x2many-detail-add", ".x2many-open-form"]) {
    find(opener).click();
    find(opener).click();
    await Promise.all(jobs);
    expect(document.querySelectorAll("dialog[open]")).toHaveLength(1);
    document.querySelector<HTMLElement>("dialog[open] .message-dialog-header button")!.click();
  }
});

test("a new line nobody typed into goes away with its edit", async () => {
  const { change, rows, cell, find, edited, focused, clickFrom } = twoLines();
  const add = async (): Promise<HTMLInputElement> => { find(".x2many-add").click(); await Promise.all(jobs); return focused(rows().length - 1, "title"); };
  // Another new line, another line, the line form and the trash of another line.
  await clickFrom(await add(), find(".x2many-add"));
  expect([rows().length, edited()]).toEqual([3, 2]);
  await clickFrom(await focused(2, "title"), cell(0, "title"));
  expect([rows().length, edited()]).toEqual([2, 0]);
  await clickFrom(await add(), find(".x2many-detail-add"));
  expect([rows().length, edited()]).toEqual([2, -1]);
  document.querySelector<HTMLElement>("dialog[open] .message-dialog-header button")!.click();
  expect(change).not.toHaveBeenCalled();
  await clickFrom(await add(), rows()[1]!.querySelector<HTMLElement>(".x2many-remove")!);
  expect(change).toHaveBeenLastCalledWith([expect.objectContaining({ id: 1 })]);
  expect(reports).toEqual([]);
});

/** The open form of a stored line, its language shown by `widget`. The server's answers to its edits come when `answer` is called. */
async function heldLineForm(widget = "char") {
  const { decodeAst, parseBoundedJson } = await import("../../../../web/packages/expr/src/index.js");
  const when = (name: string) => decodeAst(parseBoundedJson(`{"schema":1,"nodes":[{"kind":"name","name":"${name}"}]}`));
  const shelf = field("shelf", "char", { label: "Shelf" }), rare = field("rare", "boolean", { label: "Rare" });
  const note = field("note", "char", { label: "Note", modifiers: { required: when("rare"), readonly: null, invisible: null } });
  const labels = field("tag_ids", "many2many", { label: "Tags", relation: "library.tag", modifiers: { required: when("rare"), readonly: null, invisible: null } });
  const language = field("language", "char", { label: "Language" });
  const code = field("code", "char", { label: "Code", modifiers: { required: null, readonly: null, invisible: when("language") } });
  const fields = [title, shelf, rare, note, labels, language, code];
  const form: View = { type: "form", mode: "record", fields, nodes: [{ kind: "root", children: fields.map(item => ({ kind: "field", field: item, label: item.label, widget: item === labels ? "many2many_tags" : item === language ? widget : item.kind })) }] };
  const target = { ...books(), subview: { model: "library.book", list: [title], form, fields: new Map(fields.map(item => [item.name, item])) } };
  const answers: ((answer: unknown) => void)[] = [], change = vi.fn();
  const rpc = new RpcClient(async path => {
    const payload = String(path).endsWith("/onchange") ? await new Promise(resolve => { answers.push(resolve); }) : [];
    return new Response(JSON.stringify(payload), { headers: { "Content-Type": "application/json" } });
  }, () => {});
  const line = { id: 1, title: "First", shelf: "A-1", rare: false, note: "", tag_ids: [], language: "", code: "" };
  const messages = new MessageServices(document.body, error => { reports.push(error); });
  onTestFinished(() => messages.dispose());
  const { node } = fieldWidgets.get("one2many").render({ field: target, value: [line], change, rpc, context: {}, run, messages, report: error => { reports.push(error); } });
  document.body.append(node);
  node.querySelector<HTMLElement>(".x2many-open-form")!.click();
  await Promise.all(jobs);
  const dialog = document.querySelector<HTMLDialogElement>("dialog[open]")!;
  const control = (name: string): HTMLInputElement => dialog.querySelector<HTMLInputElement>(`[name="${name}"]`)!;
  return {
    answers, change, dialog, control,
    save: [...dialog.querySelectorAll("button")].find(item => item.textContent === "Save & Close")!,
    /** Puts the cursor in a field and types there. */
    edit: (name: string, text: string): HTMLInputElement => { control(name).focus(); type(text); return control(name); },
    answer: async (value: Record<string, unknown>): Promise<void> => {
      await vi.waitFor(() => expect(answers).not.toHaveLength(0));
      answers.shift()!({ value });
      await Promise.all(jobs);
    },
  };
}

test("an empty line field that is not required any more does not stop the save", async () => {
  const { change, control, save, answer } = await heldLineForm();
  for (const required of [true, false]) {
    control("rare").click();
    await answer({});
    expect([control("note").validity.valid, control("tag_ids").validity.valid]).toEqual([!required, !required]);
  }
  save.click();
  await vi.waitFor(() => expect(change).toHaveBeenCalledOnce());
  expect(reports).toEqual([]);
});

test("a click in the line form counts when the answer comes before the button is released", async () => {
  const { control, edit, answer } = await heldLineForm();
  const rare = control("rare");
  press(edit("title", " edition"), rare);
  await answer({ shelf: "B-2" });
  release(rare);
  expect(control("rare").checked).toBe(true);
  await vi.waitFor(() => expect(control("shelf").value).toBe("B-2"));
  expect(control("note").required).toBe(true);
});

test("Tab out of a field that others in the line form depend on reaches the next field", async () => {
  const { control, edit, answer } = await heldLineForm();
  tab(edit("language", "id"), control("title"));
  type("Kedua");
  expect(document.activeElement).toBe(control("title"));
  expect(control("title").value).toBe("Kedua");
  await answer({ shelf: "B-2" });
  expect(control("title").value).toBe("Kedua");
  tab(control("title"), control("shelf"));
  await vi.waitFor(() => expect(control("code")).toBeNull());
  expect(document.activeElement).toBe(control("shelf"));
  expect(control("shelf").value).toBe("B-2");
});

test("the text selected in the line form is replaced by typing after the answer came", async () => {
  const { control, edit, answer } = await heldLineForm();
  tab(edit("title", " edition"), control("shelf"));
  await answer({ note: "Checked" });
  await vi.waitFor(() => expect(control("note").value).toBe("Checked"));
  type("Z-9");
  expect(control("shelf").value).toBe("Z-9");
});

test("Save & Close checks the line form as the answer left it", async () => {
  const { change, control, edit, save, answer } = await heldLineForm();
  control("rare").click();
  await answer({});
  expect(control("note").required).toBe(true);
  press(edit("title", " edition"), save);
  // The empty note is not required any more, and the press on Save keeps the form from being drawn again.
  await answer({ rare: false });
  release(save);
  await vi.waitFor(() => expect(change).toHaveBeenCalledWith([expect.objectContaining({ title: "First edition", rare: false })]));
  expect(reports).toEqual([]);
});

test("nothing can be typed in the line form while Save & Close waits, unless the server refuses the edit", async () => {
  const { answers, change, control, edit, save, answer } = await heldLineForm();
  click(edit("title", " edition"), save);
  edit("shelf", "-2");
  expect(control("shelf").value).toBe("A-1");
  await vi.waitFor(() => expect(answers).toHaveLength(1));
  answers.shift()!("refused");
  await Promise.allSettled(jobs.splice(0));
  await vi.waitFor(() => expect(control("shelf").readOnly).toBe(false));
  edit("shelf", "-2");
  expect(control("shelf").value).toBe("A-1-2");
  expect(change).not.toHaveBeenCalled();
  click(control("shelf"), save);
  await answer({});
  await vi.waitFor(() => expect(change).toHaveBeenCalledWith([expect.objectContaining({ title: "First edition", shelf: "A-1-2" })]));
});

test("Save & Close waits for the answer to a change made meanwhile", async () => {
  const { answers, change, control, edit, save, answer } = await heldLineForm();
  click(edit("title", " edition"), save);
  control("rare").click();
  await vi.waitFor(() => expect(answers).toHaveLength(1));
  answers.shift()!({ value: {} });
  await answer({ rare: false, shelf: "B-2" });
  await vi.waitFor(() => expect(change).toHaveBeenCalledOnce());
  expect(change).toHaveBeenCalledWith([expect.objectContaining({ title: "First edition", rare: false, shelf: "B-2" })]);
});

/** The same form with a widget that hands out its environment each time it is drawn. */
async function probedLineForm() {
  const drawn: WidgetEnvironment[] = [];
  fieldWidgets.add("live_test", { kinds: ["char"], render: env => { drawn.push(env); return { node: document.createElement("span"), dispose() {} }; } });
  onTestFinished(() => { fieldWidgets.remove("live_test"); });
  return { ...await heldLineForm("live_test"), drawn };
}

test("a widget in the line form reads the values as they are now", async () => {
  const { control, edit, drawn } = await probedLineForm();
  press(edit("title", " edition"), control("shelf"));
  expect(drawn).toHaveLength(1);
  expect(drawn[0]!.values).toMatchObject({ title: "First edition" });
});

test("a job of a widget in the line form runs on the computed values, and nothing is drawn again before it ends", async () => {
  const { control, edit, answer, drawn } = await probedLineForm();
  const job = vi.fn(); let end!: () => void;
  tab(edit("title", " edition"), control("shelf"));
  drawn[0]!.run(async () => { job(drawn[0]!.values!["note"]); await new Promise<void>(resolve => { end = resolve; }); });
  await new Promise(resolve => setTimeout(resolve));
  expect(job).not.toHaveBeenCalled();
  const answered = answer({ note: "Checked" });
  await vi.waitFor(() => expect(job).toHaveBeenCalledWith("Checked"));
  await new Promise(resolve => setTimeout(resolve, 120));
  expect(drawn).toHaveLength(1);
  end(); await answered;
  await vi.waitFor(() => expect(drawn).toHaveLength(2));
});

test("a job of a widget in the line form does not run on top of an edit the server refused", async () => {
  const { control, edit, answers, drawn } = await probedLineForm();
  const job = vi.fn(async () => {});
  tab(edit("title", " edition"), control("shelf"));
  drawn[0]!.run(job);
  await vi.waitFor(() => expect(answers).toHaveLength(1));
  answers[0]!("refused");
  expect((await Promise.allSettled(jobs)).filter(({ status }) => status === "rejected")).toHaveLength(1);
  expect(job).not.toHaveBeenCalled();
});

test("Save & Close takes along what a widget in the line form is still doing, and stops when that fails", async () => {
  const { change, control, edit, save, answer, drawn, dialog } = await probedLineForm();
  click(edit("title", " edition"), control("shelf"));
  drawn[0]!.run(async () => { await new Promise(resolve => setTimeout(resolve)); throw new Error("No such language."); });
  save.click();
  await answer({}).catch(() => {});
  expect((await Promise.allSettled(jobs.splice(0))).filter(({ status }) => status === "rejected")).toHaveLength(1);
  expect(change).not.toHaveBeenCalled();
  expect(dialog.open).toBe(true);
  drawn.at(-1)!.run(async () => { await new Promise(resolve => setTimeout(resolve)); drawn.at(-1)!.change("Latin"); });
  save.click();
  await answer({ shelf: "B-2" });
  await vi.waitFor(() => expect(change).toHaveBeenCalledWith([expect.objectContaining({ title: "First edition", language: "Latin", shelf: "B-2" })]));
  expect(reports).toEqual([]);
});

test("Save & Close waits for a dialog that a widget in the line form was asked to open", async () => {
  const { change, save, answer, drawn } = await probedLineForm(), picker = document.createElement("dialog");
  drawn[0]!.run(async () => { document.body.append(picker); picker.showModal(); });
  save.click();
  await new Promise(resolve => setTimeout(resolve, 120));
  expect(change).not.toHaveBeenCalled();
  drawn[0]!.change("Latin");
  picker.remove();
  await answer({});
  await vi.waitFor(() => expect(change).toHaveBeenCalledWith([expect.objectContaining({ language: "Latin" })]));
});

test("a widget in a line reads its value as it is now", () => {
  let cell!: { value: unknown; values?: Readonly<Record<string, unknown>>; change: (value: unknown) => void };
  fieldWidgets.add("live_test", { kinds: ["char"], render: env => { cell = env; return { node: document.createElement("span"), dispose() {} }; } });
  try {
    const target = { ...books(), subview: { ...subview, list: [{ ...title, widget: "live_test" }, year] } };
    const { node } = render([{ id: 1, title: "First", publication_year: 2020 }], vi.fn(), rpcWith(() => ({})), target);
    node.querySelector<HTMLElement>('td[data-column="title"]')!.click();
    cell.change("Second");
    expect(cell.values).toMatchObject({ title: "Second" });
    expect(cell.value).toBe("Second");
  } finally { fieldWidgets.remove("live_test"); }
});

test("attachSubviews and specification stay acyclic when a nested comodel has a self-referential one2many (project -> milestone -> task -> child_ids)", async () => {
  const makeDescription = (model: string, fieldsList: Field[]): Description => {
    const form: View = {
      type: "form",
      mode: "record",
      fields: fieldsList,
      nodes: [{ kind: "root", children: fieldsList.map(f => ({ kind: "field" as const, field: f, label: f.label, widget: f.kind })) }],
    };
    const list: View = {
      type: "list",
      mode: "record",
      fields: [fieldsList[0]!],
      nodes: [{ kind: "root", children: [{ kind: "field", field: fieldsList[0]!, label: fieldsList[0]!.label, widget: fieldsList[0]!.kind }] }],
    };
    return {
      model,
      fields: new Map(fieldsList.map(f => [f.name, f])),
      views: new Map([["form", form], ["list", list]]),
    };
  };

  const load = async (model: string): Promise<Description> => {
    if (model === "project.milestone") {
      return makeDescription("project.milestone", [
        field("name", "char", { label: "Name" }),
        field("task_ids", "one2many", { label: "Tasks", relation: "project.task", relationField: "milestone_id" }),
      ]);
    }
    if (model === "project.task") {
      return makeDescription("project.task", [
        field("name", "char", { label: "Task" }),
        field("child_ids", "one2many", { label: "Subtasks", relation: "project.task", relationField: "parent_id" }),
      ]);
    }
    throw new Error(`unexpected model ${model}`);
  };

  // Case 1: project.milestone -> task_ids (project.task) -> child_ids (self-ref project.task)
  const milestoneDesc = await load("project.milestone");
  await attachSubviews(milestoneDesc, milestoneDesc.views.get("form")!, load);
  const milestoneSpec = specification(milestoneDesc.views.get("form")!.fields);
  expect(milestoneSpec).toHaveProperty("task_ids.fields.child_ids.fields.display_name");

  // Case 2: project.project -> milestone_ids -> task_ids -> child_ids
  const projectDesc = makeDescription("project.project", [
    field("name", "char", { label: "Project" }),
    field("milestone_ids", "one2many", { label: "Milestones", relation: "project.milestone", relationField: "project_id" }),
  ]);
  await attachSubviews(projectDesc, projectDesc.views.get("form")!, load);
  const projectSpec = specification(projectDesc.views.get("form")!.fields);
  expect(projectSpec).toHaveProperty("milestone_ids.fields.task_ids.fields.child_ids.fields.display_name");

  // Case 3: direct project.task -> child_ids (depth 0) still gets an editable subview without cycling.
  const taskDesc = await load("project.task");
  await attachSubviews(taskDesc, taskDesc.views.get("form")!, load);
  const childField = taskDesc.views.get("form")!.fields.find(f => f.name === "child_ids")!;
  expect(childField.subview?.form).toBeDefined();
  const taskSpec = specification(taskDesc.views.get("form")!.fields);
  expect(taskSpec).toHaveProperty("child_ids.fields.name");
});

test("lineCommands defers required-field validation during onchange (refs=true) and enforces it strictly on save (refs=false)", () => {
  const reqCurrency = field("currency_id", "many2one", { label: "Currency", required: true, relation: "res.currency" });
  const reqTitle = field("name", "char", { label: "Title", required: true });
  const lineForm: View = {
    type: "form",
    mode: "record",
    fields: [reqTitle, reqCurrency],
    nodes: [{ kind: "root", children: [
      { kind: "field", field: reqTitle, label: "Title", widget: "char" },
      { kind: "field", field: reqCurrency, label: "Currency", widget: "many2one" },
    ] }],
  };
  const lineSub: Subview = {
    model: "account.move.line",
    list: [reqTitle],
    form: lineForm,
    fields: new Map([[reqTitle.name, reqTitle], [reqCurrency.name, reqCurrency]]),
  };
  const o2m = field("invoice_line_ids", "one2many", {
    label: "Invoice Lines",
    relation: "account.move.line",
    relationField: "move_id",
    subview: lineSub,
  });
  const incompleteLine = { __key: "line_99", name: "Paper" }; // currency_id not populated yet
  // During onchange (`refs = true`), incomplete line serializes cleanly without throwing.
  expect(lineCommands(o2m, [incompleteLine], [], true)).toEqual([[0, "line_99", { name: "Paper" }]]);
  // During save (`refs = false`), missing required Currency is strictly refused.
  expect(() => lineCommands(o2m, [incompleteLine], [], false)).toThrow("Currency is required.");
});

test("parent onchange one2many line updates decode nested many2many commands cleanly for follow-up inline edits", () => {
  const taxField = field("tax_ids", "many2many", { label: "Taxes", relation: "account.tax" });
  const qtyField = field("quantity", "float", { label: "Quantity" });
  const lineForm: View = {
    type: "form",
    mode: "record",
    fields: [qtyField, taxField],
    nodes: [{ kind: "root", children: [
      { kind: "field", field: qtyField, label: "Quantity", widget: "float" },
      { kind: "field", field: taxField, label: "Taxes", widget: "many2many_tags" },
    ] }],
  };
  const lineSub: Subview = {
    model: "account.move.line",
    list: [qtyField, taxField],
    form: lineForm,
    fields: new Map([[qtyField.name, qtyField], [taxField.name, taxField]]),
  };
  const o2m = field("invoice_line_ids", "one2many", {
    label: "Invoice Lines",
    relation: "account.move.line",
    relationField: "move_id",
    subview: lineSub,
  });
  const initial = { invoice_line_ids: [{ __key: "line_1", quantity: 1, tax_ids: [] }] };
  const updated = applyOnchangeUpdate(
    [o2m],
    initial,
    { invoice_line_ids: [[1, "line_1", { tax_ids: [[5, 0, 0], [4, 7, { id: 7, display_name: "VAT 11%" }]] }]] },
    false,
  );
  const nextLines = updated.values["invoice_line_ids"] as Record<string, unknown>[];
  expect(nextLines[0]!["tax_ids"]).toEqual([{ id: 7, display_name: "VAT 11%" }]);
  // Subsequent inline edit (quantity -> 2) serializes tax_ids cleanly without "Invalid response.".
  const editedLine = { ...nextLines[0], quantity: 2 };
  expect(lineOnchangeValues(lineForm.fields, editedLine)).toEqual({ quantity: 2, tax_ids: [[6, 0, [7]]] });
  expect(lineCommands(o2m, [editedLine], [], true)).toEqual([[0, "line_1", { quantity: 2, tax_ids: [[6, 0, [7]]] }]]);
});
