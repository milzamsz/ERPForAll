/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import type { WidgetEnvironment, WidgetHandle } from "@erpforall/client";

type Values = Readonly<Record<string, unknown>>;
type Provider = { provider_id: number } | { name: string; family: string; base_url: string };
interface Catalog { models: string[]; allowed_models: string[] }

function providerOf(values: Values, multiple: boolean): Provider | undefined {
  if (multiple) {
    const { name, family, base_url } = values;
    if (typeof name === "string" && name && typeof family === "string" && family && typeof base_url === "string" && base_url)
      return { name, family, base_url };
    return undefined;
  }
  const ref = values["provider_id"];
  const id = Array.isArray(ref) ? ref[0] : ref !== null && typeof ref === "object" && "id" in ref ? ref.id : ref;
  return typeof id === "number" && Number.isSafeInteger(id) && id > 0 ? { provider_id: id } : undefined;
}

function identifiers(value: unknown): string[] {
  if (!Array.isArray(value) || !value.every(id => typeof id === "string" && /^[!-~]{1,1024}$/.test(id))
      || new Set(value).size !== value.length) throw new Error("The provider returned an invalid model list.");
  return value;
}

async function fetchCatalog(provider: Provider, token: string | undefined, signal: AbortSignal): Promise<Catalog> {
  if (!token) throw new Error("Reload the page to renew the settings session.");
  const response = await fetch("/erp/ai/provider/models", { method: "POST", credentials: "same-origin", redirect: "error",
    headers: { "Content-Type": "application/json", "X-CSRF-Token": token }, body: JSON.stringify(provider), signal });
  if (!response.ok) {
    if (response.status === 401 || response.status === 403) throw new Error("A Settings administrator session is required to load models.");
    throw new Error("Could not retrieve models. Check the provider connection and server credentials, then retry.");
  }
  const data = await response.json() as Catalog;
  return { models: identifiers(data.models), allowed_models: identifiers(data.allowed_models) };
}

function picker(env: WidgetEnvironment, multiple: boolean): WidgetHandle {
  const draft = env.draft;
  if (!draft) throw new Error("The model selector requires a record form.");
  let values = env.values ?? {}, field = env.field;
  function selected(raw: unknown): string[] {
    if (raw === false || raw == null || raw === "") return [];
    if (multiple) return identifiers(raw);
    if (typeof raw !== "string") throw new Error("Invalid saved model.");
    return [raw];
  }
  let choice = selected(env.value);
  const initialChoice = [...choice], initialProvider = JSON.stringify(providerOf(values, multiple));
  const node = document.createElement("div");
  node.className = "field-label ai-model-picker";
  const label = document.createElement("label");
  const caption = document.createElement("span");
  const select = document.createElement("select");
  select.name = field.name;
  select.id = "ai-model-" + crypto.randomUUID();
  label.htmlFor = select.id;
  caption.append(label);
  const editor = document.createElement("div");
  editor.className = "ai-model-editor";
  const actions = document.createElement("div");
  actions.className = "ai-model-actions";
  const selectedList = document.createElement("ul");
  selectedList.className = "ai-model-selection";
  const status = document.createElement("span");
  status.setAttribute("role", "status");
  const retry = document.createElement("button");
  retry.type = "button"; retry.className = "link"; retry.textContent = "Retry";
  const note = document.createElement("span");
  note.className = "field-error"; note.setAttribute("role", "alert");
  actions.append(select, retry);
  editor.append(actions, selectedList, status, note);
  node.append(caption, editor);

  let busy = false, invalid = false, dead = false, failure = "", inactive = false;
  let key: string | undefined, request: AbortController | undefined, catalog: Catalog | undefined;
  const isOriginal = () => initialProvider === key && choice.length === initialChoice.length && choice.every((id, i) => id === initialChoice[i]);
  const offered = (id: string) => Boolean(catalog?.models.includes(id) && (multiple || catalog.allowed_models.includes(id)));

  function validate(): boolean {
    let message = "";
    if (!field.readonly) {
      if (field.required && !choice.length) message = multiple ? "Select at least one allowed model." : "Select a model for this provider.";
      else if (multiple && typeof values["model_limit"] === "number" && choice.length > values["model_limit"])
        message = "The selection exceeds the maximum model count.";
      else if (!multiple && !isOriginal() && choice.some(id => !offered(id))) message = "Choose an available model for the selected provider.";
    }
    select.setCustomValidity(message); select.setAttribute("aria-invalid", String(Boolean(message)));
    note.textContent = message; note.hidden = !message;
    invalid = Boolean(message);
    return !invalid;
  }

  function change(next: string[]) {
    choice = next;
    draft!.stage(multiple ? [...next] : next[0] ?? false);
    validate(); draw(); draft!.commit();
  }
  function draw() {
    const focused = document.activeElement;
    const previousButtons = Array.from(selectedList.querySelectorAll("button"));
    const focusIndex = focused instanceof HTMLButtonElement ? previousButtons.indexOf(focused) : -1;
    label.textContent = field.label;
    select.setAttribute("aria-required", String(Boolean(field.required)));
    const edit = !field.readonly && !busy;
    const options = [new Option(multiple ? "Add a model…" : "Select a model…", "")];
    const permitted = catalog?.models.filter(id => offered(id)) ?? [];
    for (const id of permitted) {
      if (!multiple || !choice.includes(id)) options.push(new Option(id, id));
    }
    const current = choice[0];
    if (!multiple && current && !permitted.includes(current)) {
      const saved = new Option(catalog ? current + " (unavailable)" : current, current);
      saved.disabled = true; options.push(saved);
    }
    select.replaceChildren(...options);
    select.value = multiple ? "" : current ?? "";
    select.disabled = !edit || !catalog || permitted.length === 0;
    selectedList.hidden = !multiple || !choice.length;
    selectedList.replaceChildren();
    if (multiple) for (const id of choice) {
      const item = document.createElement("li"); item.textContent = id;
      if (!field.readonly) {
        const remove = document.createElement("button");
        remove.type = "button"; remove.textContent = "×"; remove.disabled = !edit;
        remove.dataset["modelId"] = id;
        remove.setAttribute("aria-label", "Remove " + id); remove.onclick = () => change(choice.filter(name => name !== id));
        item.append(remove);
      }
      selectedList.append(item);
    }
    const deferred = inactive && !request;
    const message = !key ? (multiple ? "Enter the provider name and endpoint to load its models." : "Select a provider to load its models.")
      : deferred ? "This provider is inactive. Saved models are shown without contacting it."
      : failure || (!catalog ? "Loading models…" : !catalog.models.length ? "This provider returned no models."
      : !multiple && !permitted.length ? "Allow an available model in AI Providers first." : "");
    status.textContent = message; status.hidden = !message;
    retry.textContent = deferred ? "Load models" : failure ? "Retry" : "Refresh models";
    retry.hidden = !key || (!deferred && !catalog && !failure); retry.disabled = !edit;
    if (focusIndex >= 0 && edit) {
      const buttons = Array.from(selectedList.querySelectorAll("button"));
      const same = buttons.find(button => button.dataset["modelId"] === previousButtons[focusIndex]!.dataset["modelId"]);
      const target = same ?? buttons[Math.min(focusIndex, buttons.length - 1)] ?? (select.disabled ? retry : select);
      if (!target.hidden && !target.disabled) target.focus({ preventScroll: true });
    }
    if (invalid) validate();
  }

  function load(force = false) {
    const provider = providerOf(values, multiple), next = JSON.stringify(provider);
    const disabled = multiple && values["active"] === false;
    if (!force && next === key && disabled === inactive) { draw(); return; }
    request?.abort(); request = undefined; key = next; inactive = disabled; catalog = undefined; failure = "";
    if (provider && (!inactive || force)) {
      const controller = new AbortController(); request = controller;
      void fetchCatalog(provider, env.rpc.csrfToken, controller.signal).then(result => {
        if (!dead && !controller.signal.aborted) { catalog = result; draw(); }
      }).catch((error: unknown) => {
        if (!dead && !controller.signal.aborted) {
          failure = error instanceof Error ? error.message : "Could not retrieve models."; draw();
        }
      });
    }
    draw();
  }
  select.onchange = () => {
    const id = select.value;
    if (!dead && !select.disabled && id && offered(id)) change(multiple ? [...choice, id] : [id]);
  };
  retry.onclick = () => load(true);
  load();
  return { node, dispose() { dead = true; request?.abort(); }, draft: {
    admit(raw) { selected(raw); }, flush() {},
    update(raw, nextField, siblings) { choice = selected(raw); field = nextField; values = siblings ?? values; load(); },
    validate, focus: () => select.focus(), setDisabled(value) { busy = value; draw(); },
  } };
}

export const modelList = (env: WidgetEnvironment): WidgetHandle => picker(env, true);
export const providerModel = (env: WidgetEnvironment): WidgetHandle => picker(env, false);
