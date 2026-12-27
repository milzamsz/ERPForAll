/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import {
  attachmentViewerFile,
  button,
  createFolderPanel,
  createSidebarPanel,
  createDropzone,
  el,
  errorMessage,
  openDocumentViewer,
  readViewerLimits,
  loadPdfRenderer,
  showFileThumbnail,
  recordFormAction,
  registerClientAction,
  registerFieldWidget,
  resolveFieldWidget,
  relatedId,
  icon,
  workspacePage,
  type ClientActionEnvironment,
  type ClientActionHandle,
  type IconName,
  type WidgetEnvironment,
  type WidgetHandle,
  type WorkspaceRecord,
  type WorkspaceQuery,
} from "@erpforall/client";
import { fileType, fileMark, iconButton } from "./file-presentation.js";

export async function workspace(env: ClientActionEnvironment): Promise<ClientActionHandle> {
  const tr = (en: string, id: string) => (env.editorLocale.lang.startsWith("id") ? id : en);
  const company = env.currentCompanyId;
  if (!company) throw Error(tr("Choose a company.", "Pilih perusahaan."));
  const context = { allowed_company_ids: [company], active_test: false };
  let limits: ReturnType<typeof readViewerLimits> | undefined;
  let limitsUntil = 0;
  let rendererWarmup: number | undefined;
  function viewerLimits() {
    if (!limits || performance.now() >= limitsUntil) {
      limitsUntil = performance.now() + 30_000;
      limits = readViewerLimits(env.rpc);
    }
    return limits;
  }
  const root = el("section", undefined, "documents-workspace search-panel-layout"),
    main = el("section", undefined, "document-library"),
    details = el("aside");
  details.className = "document-details";
  details.hidden = true;
  const table = el("table"),
    body = el("tbody"),
    head = el("thead"),
    headings = el("tr");
  const pager = el("div", undefined, "document-pager"),
    summary = el("span");
  const search = el("input");
  search.type = "search";
  search.maxLength = 200;
  search.placeholder = tr("Search files", "Cari berkas");
  search.setAttribute("aria-label", search.placeholder);
  const scope = el("select");
  scope.setAttribute("aria-label", tr("Search in", "Cari dalam"));
  for (const [value, name] of [
    ["name", tr("Filename", "Nama berkas")],
    ["content", tr("Extracted text", "Teks hasil ekstraksi")],
  ])
    scope.add(new Option(name, value));
  const mode = el("select");
  mode.setAttribute("aria-label", tr("File status", "Status berkas"));
  mode.add(new Option(tr("Active files", "Berkas aktif"), "active"));
  mode.add(new Option(tr("Archive", "Arsip"), "archive"));
  mode.add(new Option(tr("Favorites", "Favorit"), "favorites"));
  mode.add(new Option(tr("File requests", "Permintaan berkas"), "requests"));
  let favorites: Set<number> | undefined;
  async function readFavorites() {
    const ids = await env.rpc.call("documents.document", "erp_favorites", { context });
    if (!Array.isArray(ids) || !ids.every(Number.isSafeInteger)) throw Error("Invalid favorites response.");
    favorites = new Set(ids as number[]);
    return favorites;
  }
  const limit = 50,
    selected = new Map<number, number>();
  let folder: number | null = null,
    offset = 0,
    ticket = 0,
    detailTicket = 0,
    total = 0,
    busy = false,
    disposed = false;
  const signal = new AbortController();
  const read = (
    model: string,
    domain: unknown[],
    fields: WorkspaceQuery["fields"],
    order: string,
    count: number,
    skip = 0,
  ) =>
    workspacePage(env.rpc, {
      model,
      domain,
      fields,
      order,
      limit: count,
      offset: skip,
      context,
      signal: signal.signal,
    });
  const call = (model: string, method: string, args: Record<string, unknown>) =>
    env.rpc.call(model, method, { ...args, context }, { write: true });
  function control(label: string, job: () => Promise<void>, primary = false) {
    return button(
      label,
      () =>
        env.run(async () => {
          if (busy || disposed) return;
          busy = true;
          try {
            await job();
          } finally {
            busy = false;
          }
        }),
      primary ? "erp-button erp-button-primary" : "erp-button",
    );
  }
  let folderName = "";
  let inspected: number | undefined;
  let thumbnail: AbortController | undefined;
  let returnFocus: HTMLButtonElement | undefined;
  function closeDetails(restoreFocus = false) {
    details.hidden = true;
    thumbnail?.abort();
    detailTicket++;
    inspected = undefined;
    body.querySelector("[data-inspected]")?.removeAttribute("data-inspected");
    if (restoreFocus && returnFocus?.isConnected) returnFocus.focus();
  }
  function reset() {
    offset = 0;
    selected.clear();
    closeDetails();
    env.run(refresh);
  }
  const privateFolders = new Set<number>();
  const folders = createFolderPanel({
    title: tr("Folders", "Folder"),
    rootLabel: tr("All folders", "Semua folder"),
    moreLabel: tr("More folders", "Folder lainnya"),
    async children(parent, cursor) {
      const page = await read(
        "documents.folder",
        [
          ["active", "=", true],
          ["company_id", "=", company],
          ["parent_id", "=", parent ?? false],
        ],
        ["name", "private"],
        "name asc,id asc",
        60,
        cursor,
      );
      for (const record of page.records) {
        if (record["private"] === true) privateFolders.add(record.id);
        else privateFolders.delete(record.id);
      }
      return { items: page.records.map((r) => ({ id: r.id, name: String(r["name"]) })), total: page.total };
    },
    select(id) {
      folder = id;
      folderName = folders.current()?.name ?? "";
      folderForm.open = false;
      if (!choosingDestination) rail.closeOnNarrow();
      privateFolder.checked = id === null;
      privateFolder.disabled = id !== null;
      const isPrivate = id !== null && privateFolders.has(id);
      folderForm.hidden = isPrivate;
      sharing.hidden = !isPrivate;
      sharing.open = false;
      login.value = "";
      acceptDestination.disabled = folder === null;
      chooseText.textContent = folderName || tr("Choose an upload folder", "Pilih folder tujuan unggahan");
      reset();
    },
    report(error) {
      if (!disposed) env.notice(errorMessage(error));
    },
  });
  const newFolder = el("input");
  newFolder.placeholder = tr("Folder name", "Nama folder");
  newFolder.setAttribute("aria-label", newFolder.placeholder);
  newFolder.maxLength = 255;
  const privateFolder = el("input");
  privateFolder.type = "checkbox";
  privateFolder.checked = true;
  const privacy = el("label", tr("Private folder", "Folder pribadi"));
  privacy.prepend(privateFolder);
  const create = control(tr("Create folder", "Buat folder"), async () => {
    const name = newFolder.value.trim();
    if (!name) {
      newFolder.focus();
      return;
    }
    await call("documents.folder", "create", {
      vals_list: [{ name, company_id: company, private: privateFolder.checked, parent_id: folder ?? false }],
    });
    newFolder.value = "";
    folderForm.open = false;
    await folders.refresh();
  });
  const folderForm = el("details", undefined, "document-folder-form");
  const addFolder = el("summary", tr("New folder", "Folder baru"));
  addFolder.prepend(icon("plus"));
  const fields = el("div", undefined, "folder-create");
  fields.append(newFolder, privacy, create);
  folderForm.append(addFolder, fields);
  const sharing = el("details");
  sharing.hidden = true;
  const login = el("input");
  login.type = "text";
  login.maxLength = 254;
  login.autocomplete = "off";
  login.placeholder = tr("Account login", "Login pengguna");
  login.setAttribute("aria-label", login.placeholder);
  const setReader = (enabled: boolean) => async () => {
    const target = login.value.trim();
    if (!target || !folder) {
      login.focus();
      return;
    }
    await call("documents.folder", "erp_share_reader", { ids: [folder], login: target, enabled });
    login.value = "";
    env.notice(enabled ? tr("Reader added.", "Akses baca diberikan.") : tr("Reader removed.", "Akses baca dicabut."));
  };
  const readers = el("div", undefined, "folder-create");
  readers.append(
    login,
    control(tr("Grant access", "Beri akses"), setReader(true)),
    control(tr("Revoke access", "Cabut akses"), setReader(false)),
  );
  sharing.append(el("summary", tr("Manage readers", "Kelola pembaca")), readers);
  sharing.className = "document-sharing";
  folders.element.append(folderForm, sharing);
  const rail = createSidebarPanel({
    region: tr("Library navigation", "Navigasi pustaka"), summary: tr("Library", "Pustaka"),
    show: tr("Show library panel", "Tampilkan panel pustaka"), hide: tr("Hide library panel", "Sembunyikan panel pustaka"),
  });
  rail.element.classList.add("document-sidebar");
  const collections = el("nav", undefined, "document-collections");
  collections.setAttribute("aria-label", tr("Library", "Pustaka"));
  collections.append(el("h2", tr("Library", "Pustaka")));
  const collectionNames: Record<string, string> = {
    active: tr("All documents", "Semua dokumen"), favorites: tr("Favorites", "Favorit"),
    requests: tr("File requests", "Permintaan berkas"), archive: tr("Archive", "Arsip"),
  };
  const collectionIcons: Record<string, IconName> = { active: "files", favorites: "tag", requests: "inbox", archive: "archive" };
  for (const [value, label] of Object.entries(collectionNames)) {
    const item = button(label, () => {
      mode.value = value;
      if (value === "active" && folder !== null) {
        folders.home();
        return;
      }
      rail.closeOnNarrow();
      reset();
    }, "document-collection");
    item.prepend(icon(collectionIcons[value]!));
    item.dataset["collection"] = value;
    collections.append(item);
  }
  rail.body.append(collections, folders.element);
  let choosingDestination = false;
  const choose = el("div", undefined, "document-destination");
  choose.hidden = true;
  choose.setAttribute("role", "status");
  const chooseText = el("span", tr("Choose an upload folder", "Pilih folder tujuan unggahan"));
  const acceptDestination = button(tr("Choose files", "Pilih berkas"), () => {
    choosingDestination = false;
    choose.hidden = true;
    rail.closeOnNarrow();
    upload();
  }, "erp-button erp-button-primary");
  choose.append(chooseText, acceptDestination, iconButton(tr("Cancel upload", "Batalkan unggahan"), "x", () => {
    choosingDestination = false;
    choose.hidden = true;
    rail.closeOnNarrow();
    uploadButton.focus();
  }));
  const inputs = new Set<HTMLInputElement>();
  function upload(revision?: WorkspaceRecord, request?: WorkspaceRecord) {
    if (!folder && !revision && !request) {
      choosingDestination = true;
      choose.hidden = false;
      acceptDestination.disabled = true;
      rail.setOpen(true);
      const firstFolder = folders.element.querySelector<HTMLButtonElement>(".erp-folder-trail + div button");
      (firstFolder ?? addFolder).focus();
      return;
    }
    const destination = folder,
      file = el("input");
    file.type = "file";
    file.multiple = !revision && !request;
    inputs.add(file);
    file.oncancel = () => {
      inputs.delete(file);
    };
    file.onchange = () => {
      inputs.delete(file);
      const files = Array.from(file.files ?? []);
      env.run(() => uploadFiles(files, destination, revision, request));
    };
    file.click();
  }
  async function uploadFiles(
    files: readonly File[],
    destination: number | null,
    revision?: WorkspaceRecord,
    request?: WorkspaceRecord,
  ) {
    if (!env.csrfToken) throw Error(tr("Sign in to upload.", "Masuk untuk mengunggah."));
    let completed = 0;
    try {
      for (const f of files) {
        const { upload_id } = await env.rpc.postAttachmentUpload(f, env.csrfToken, signal.signal);
        if (request) {
          await call("documents.request", "erp_submit", { ids: [request.id], name: f.name, upload_id });
          completed++;
          continue;
        }
        const args = revision
          ? {
              ids: [revision.id],
              expected_version_id: relatedId(revision["current_version_id"]),
              name: f.name,
              upload_id,
            }
          : { folder_id: destination, name: f.name, upload_id };
        await call("documents.document", revision ? "erp_add_version" : "erp_create_file", args);
        completed++;
      }
    } finally {
      if (!disposed) {
        if (completed) env.notice(tr("Files uploaded", "Berkas diunggah") + " · " + completed);
        await refresh();
      }
    }
  }
  const dropzone = createDropzone({
    target: main,
    signal: signal.signal,
    disabled: () => folder === null || mode.value !== "active",
    onDrop(event) {
      const files = Array.from(event.dataTransfer?.files ?? []),
        destination = folder;
      if (files.length && destination) env.run(() => uploadFiles(files, destination));
    },
  });
  dropzone.node.textContent = tr("Drop files into this folder", "Lepaskan berkas ke folder ini");
  main.append(dropzone.node);
  const toolbar = el("div", undefined, "document-tools");
  const mergeName = el("input");
  mergeName.value = "Merged.pdf";
  mergeName.setAttribute("aria-label", tr("Merged filename", "Nama PDF gabungan"));
  const merge = control(tr("Merge selected PDFs", "Gabungkan PDF terpilih"), async () => {
    await call("documents.version", "erp_pdf_merge", {
      version_ids: [...selected.values()],
      name: mergeName.value,
    });
    env.notice(tr("Merge queued.", "Penggabungan masuk antrean."));
    selected.clear();
    await refresh();
  });
  const selection = el("div", undefined, "document-tools document-selection");
  selection.append(mergeName, merge);
  selection.hidden = true;
  function updateSelection() {
    selection.hidden = selected.size < 2;
    merge.textContent = tr("Merge PDFs", "Gabungkan PDF") + " (" + selected.size + ")";
  }
  const uploadButton = button(tr("Upload files", "Unggah berkas"), () => upload(), "erp-button erp-button-primary");
  const newRequest = control(tr("Request a file", "Minta berkas"), async () => {
    if (!env.openAction) throw Error(tr("File request navigation is unavailable.", "Navigasi permintaan berkas tidak tersedia."));
    await env.openAction({
      xmlId: "documents.request_action",
      viewMode: "form",
      domain: [],
      context: folder ? { default_folder_id: folder } : {},
    });
  }, true);
  uploadButton.prepend(icon("plus"));
  newRequest.prepend(icon("plus"));
  const title = el("h1"), count = el("span", undefined, "document-count");
  const heading = el("header", undefined, "document-heading");
  heading.append(title, count, uploadButton, newRequest);
  const searchBox = el("div", undefined, "document-search");
  searchBox.append(icon("search"), search, scope);
  const layouts = el("div", undefined, "document-layouts");
  layouts.setAttribute("role", "group");
  layouts.setAttribute("aria-label", tr("File layout", "Tampilan berkas"));
  function loadImageThumbnails() {
    if (root.dataset["layout"] !== "grid") return;
    for (const image of body.querySelectorAll<HTMLImageElement>("img[data-thumbnail]")) {
      image.src = image.dataset["thumbnail"]!;
      image.removeAttribute("data-thumbnail");
    }
  }
  const viewButtons = (["list", "grid"] as const).map(layout => {
    const item = iconButton(layout === "list" ? tr("List view", "Tampilan daftar") : tr("Grid view", "Tampilan petak"),
      layout === "list" ? "list" : "layout-grid", () => {
        root.dataset["layout"] = layout;
        loadImageThumbnails();
        for (const toggle of viewButtons) toggle.setAttribute("aria-pressed", String(toggle === item));
      });
    item.setAttribute("aria-pressed", String(layout === "list"));
    return item;
  });
  layouts.append(...viewButtons);
  toolbar.append(searchBox, mode, layouts);
  head.append(headings);
  table.append(head, body);
  const prev = button(
    tr("Previous", "Sebelumnya"),
    () => {
      offset = Math.max(0, offset - limit);
      env.run(refresh);
    },
    "erp-button",
  );
  const next = button(
    tr("Next", "Berikutnya"),
    () => {
      offset += limit;
      env.run(refresh);
    },
    "erp-button",
  );
  pager.append(prev, summary, next);
  main.append(heading, toolbar, choose, selection, table, pager);
  const content = el("div", undefined, "document-workspace-content");
  content.append(main, details);
  root.append(rail.element, content);
  details.setAttribute("aria-label", tr("File details", "Detail berkas"));
  root.addEventListener("keydown", event => {
    if (event.key !== "Escape") return;
    if (!details.hidden) closeDetails(true);
    else if (rail.element.contains(document.activeElement) && !rail.body.hidden) {
      rail.setOpen(false);
      rail.toggleButton.focus();
    }
  });
  env.host.append(root);
  const dateFormat = new Intl.DateTimeFormat(env.editorLocale.lang.replace("_", "-"), {
    day: "numeric", month: "short", year: "numeric", timeZone: env.editorLocale.tz,
  });
  const size = (n: unknown) =>
    typeof n === "number" ? (n >= 1048576 ? (n / 1048576).toFixed(1) + " MB" : Math.ceil(n / 1024) + " KB") : "—";
  async function revokeLinks(model: string, id: number) {
    const revoked = await call(model, "erp_revoke_public", { ids: [id] });
    env.notice(revoked
      ? tr("Links revoked.", "Tautan dicabut.")
      : tr("No link was revoked.", "Tidak ada tautan yang dicabut."));
  }
  async function inspect(row: WorkspaceRecord) {
    const seq = ++detailTicket;
    thumbnail?.abort();
    const history = await read(
      "documents.version",
      [["document_id", "=", row.id]],
      ["name", "sequence", "attachment_id", "mimetype", "file_size"],
      "sequence desc",
      50,
    );
    if (disposed || seq !== detailTicket) return;
    const opening = details.hidden || inspected !== row.id;
    inspected = row.id;
    for (const line of body.rows) line.toggleAttribute("data-inspected", line.dataset["id"] === String(inspected));
    details.hidden = false;
    details.replaceChildren();
    const close = iconButton(tr("Close file details", "Tutup detail berkas"), "x", () => closeDetails(true));
    const detailHeader = el("div", undefined, "document-detail-heading");
    detailHeader.append(el("strong", tr("File details", "Detail berkas")), close);
    const tools = el("div", undefined, "document-tools");
    tools.append(
      button(
        tr("Open record", "Buka detail"),
        () =>
          env.run(() =>
            env.open(recordFormAction("documents.document", row.id, tr("Document", "Dokumen"))),
          ),
        "erp-button",
      ),
    );
    if (mode.value !== "archive")
      tools.append(button(tr("New version", "Versi baru"), () => upload(row), "erp-button"));
    tools.append(
      control(mode.value !== "archive" ? tr("Archive", "Arsipkan") : tr("Restore", "Pulihkan"), async () => {
        await call("documents.document", "write", { ids: [row.id], vals: { active: mode.value === "archive" } });
        details.hidden = true;
        await refresh();
      }),
    );
    const saved = favorites ?? (await readFavorites());
    if (disposed || seq !== detailTicket) return;
    tools.append(
      control(
        saved.has(row.id)
          ? tr("Remove favorite", "Hapus dari favorit")
          : tr("Add to favorites", "Tambah ke favorit"),
        async () => {
          await call("documents.document", "erp_favorite", { ids: [row.id], enabled: !saved.has(row.id) });
          favorites = undefined;
          await refresh();
          await inspect(row);
        },
      ),
    );
    const type = fileType(String(row["name"]), row["mimetype"], tr);
    const identity = el("div", undefined, "document-identity");
    const fileInfo = el("div");
    fileInfo.append(el("h2", String(row["name"])), el("span", type.label + " · " + size(row["file_size"])));
    identity.append(fileMark(type), fileInfo);
    details.append(detailHeader, identity);
    const latest = history.records.find(v => v.id === relatedId(row["current_version_id"]));
    const attachmentId = relatedId(latest?.["attachment_id"]);
    const file = attachmentId && attachmentViewerFile({ id: attachmentId, name: String(row["name"]), mimetype: String(row["mimetype"]) });
    if (file) {
      const services = { rpc: env.rpc, dialogs: env.messages.dialogs, limits: viewerLimits };
      const preview = button("", () => openDocumentViewer(services, [file]), "document-preview-card");
      const caption = el("span", tr("Open preview", "Buka pratinjau"));
      caption.prepend(icon("zoom-in"));
      const picture = el("span", undefined, "document-thumbnail");
      picture.append(fileMark(type));
      preview.append(picture, caption);
      details.append(preview);
      if (typeof latest?.["file_size"] === "number" && latest["file_size"] <= 4 * 1024 * 1024) {
        thumbnail = new AbortController();
        const signal = thumbnail.signal;
        void showFileThumbnail(picture, file, services, signal).catch(() => {
          if (!signal.aborted) caption.lastChild!.textContent = tr("Open full preview", "Buka pratinjau penuh");
        });
      }
    }
    details.append(tools, el("h3", tr("Version history", "Riwayat versi")));
    if (opening) close.focus({ preventScroll: true });
    for (const version of history.records) {
      const group = el("section", undefined, "document-version"),
        bar = el("div", undefined, "document-tools");
      const versionTitle = el("header");
      versionTitle.append(icon("layers"), el("strong", tr("Version", "Versi") + " " + String(version["sequence"])));
      if (version.id === relatedId(row["current_version_id"]))
        versionTitle.append(el("span", tr("Current", "Terkini"), "document-current"));
      group.append(versionTitle, el("p", String(version["name"])));
      const more = el("details", undefined, "document-version-options");
      const extra = el("div", undefined, "document-tools");
      more.append(el("summary", tr("More version actions", "Tindakan versi lainnya")), extra);
      bar.append(control(tr("Version details", "Detail versi"), async () => {
        await env.open(recordFormAction("documents.version", version.id, tr("Version details", "Detail versi")));
      }));
      const attachment = relatedId(version["attachment_id"]);
      if (attachment) {
        const link = el("a", tr("Download", "Unduh"));
        link.href = "/erp/content/" + attachment + "?download=true";
        link.className = "erp-button";
        bar.append(link);
        const file = attachmentViewerFile({
          id: attachment,
          name: String(version["name"]),
          mimetype: String(version["mimetype"]),
        });
        if (file)
          bar.prepend(
            button(
              tr("Preview", "Pratinjau"),
              () => openDocumentViewer({ rpc: env.rpc, dialogs: env.messages.dialogs, limits: viewerLimits }, [file]),
              "erp-button",
            ),
          );
      }
      if (mode.value !== "archive") {
        const current = relatedId(row["current_version_id"]);
        if (current && version.id !== current)
          extra.append(
            control(tr("Restore this version", "Pulihkan versi ini"), async () => {
              await call("documents.version", "erp_restore_version", {
                ids: [version.id],
                expected_version_id: current,
              });
              details.hidden = true;
              await refresh();
            }),
          );
        extra.append(
          control(tr("Share link", "Tautan berbagi"), async () => {
            const path = await call("documents.version", "erp_share_public", {
              ids: [version.id],
              lifetime_seconds: 86400,
            });
            if (typeof path !== "string" || !path.startsWith("/erp/shared-file#"))
              throw Error("Invalid file link.");
            const copy = el("input");
            copy.readOnly = true;
            copy.value = location.origin + path;
            copy.setAttribute("aria-label", tr("Link valid for 24 hours", "Tautan berlaku 24 jam"));
            group.append(copy);
            copy.select();
          }),
          control(tr("Revoke links", "Cabut tautan"), async () => {
            await revokeLinks("documents.version", version.id);
            await inspect(row);
          }),
        );
        if (/^(application\/pdf|image\/(jpeg|png))$/.test(String(version["mimetype"]))) {
          for (const structured of [false, true])
            extra.append(
              control(
                structured ? tr("Extract layout", "Ekstrak tata letak") : tr("Extract text", "Ekstrak teks"),
                async () => {
                  await call("documents.version", "erp_extract_text", { ids: [version.id], structured });
                  env.notice(tr("Extraction queued.", "Ekstraksi masuk antrean."));
                },
              ),
            );
        }
        if (version["mimetype"] === "application/pdf") {
          const pages = el("input");
          pages.placeholder = tr("Pages e.g. 1,2", "Halaman mis. 1,2");
          pages.setAttribute("aria-label", pages.placeholder);
          const selection = () => {
            const nums = pages.value.split(",").map((s) => Number(s.trim()));
            if (!nums.every((n) => Number.isSafeInteger(n) && n > 0))
              throw Error(tr("Enter positive page numbers.", "Masukkan nomor halaman positif."));
            return nums;
          };
          extra.append(
            pages,
            control(tr("Split every page", "Pisahkan semua halaman"), async () => {
              await call("documents.version", "erp_pdf_split", { ids: [version.id], groups: [] });
              env.notice(tr("Split queued.", "Pemisahan masuk antrean."));
            }),
            control(tr("Rotate 90°", "Putar 90°"), async () => {
              await call("documents.version", "erp_pdf_rotate", {
                ids: [version.id],
                pages: selection(),
                degrees: 90,
              });
              env.notice(tr("Rotation queued.", "Pemutaran masuk antrean."));
            }),
          );
        }
      }
      group.append(bar);
      if (extra.childElementCount) group.append(more);
      details.append(group);
    }
  }
  async function requests(seq: number) {
    const domain: unknown[] = [["folder_id.company_id", "=", company]];
    if (folder) domain.push(["folder_id", "=", folder]);
    if (search.value.trim()) domain.push(["name", "ilike", search.value.trim()]);
    const docs = await read(
      "documents.request",
      domain,
      { name: {}, state: {}, deadline: {}, folder_id: {}, assignee_id: { fields: { display_name: {} } } },
      "id desc",
      limit,
      offset,
    );
    if (disposed || seq !== ticket) return;
    body.replaceChildren();
    selection.hidden = true;
    for (const row of docs.records) {
      const line = el("tr"),
        name = el("td"),
        actions = el("td");

      name.append(
        button(
          String(row["name"]),
          () =>
            env.run(() =>
              env.open(recordFormAction("documents.request", row.id, tr("File request", "Permintaan berkas"))),
            ),
          "document-filename",
        ),
      );
      if (row["state"] === "open") {
        const assign = el("details");
        const assignee = el("input");
        assignee.maxLength = 254;
        assignee.placeholder = tr("Account login", "Login pengguna");
        assignee.setAttribute("aria-label", assignee.placeholder);
        assign.append(el("summary", tr("Assign request", "Tugaskan permintaan")), assignee,
          control(tr("Assign", "Tugaskan"), async () => {
            const target = assignee.value.trim();
            if (!target) {
              assignee.focus();
              return;
            }
            await call("documents.request", "erp_assign_user", { ids: [row.id], login: target });
            env.notice(tr("Request assigned.", "Permintaan ditugaskan."));
            await refresh();
          }));
        const requestMenu = el("details", undefined, "document-request-options");
        const requestTools = el("div", undefined, "document-tools");
        requestMenu.append(el("summary", tr("Manage request", "Kelola permintaan")), requestTools);
        actions.append(button(tr("Submit file", "Serahkan berkas"), () => upload(undefined, row), "erp-button"), requestMenu);
        requestTools.append(
          control(tr("Create upload link", "Buat tautan unggah"), async () => {
            const path = await call("documents.request", "erp_share_public", {
              ids: [row.id],
              lifetime_seconds: 86400,
            });
            if (typeof path !== "string" || !path.startsWith("/erp/shared-file#"))
              throw Error("Invalid upload link.");
            const output = el("input");
            output.readOnly = true;
            output.value = location.origin + path;
            output.setAttribute(
              "aria-label",
              tr("Upload link valid for 24 hours", "Tautan unggah berlaku 24 jam"),
            );
            actions.append(output);
            output.select();
          }),
          control(tr("Revoke links", "Cabut tautan"), async () => {
            await revokeLinks("documents.request", row.id);
            await refresh();
          }),
          assign,
        );
      }
      const state = String(row["state"] ?? "");
      const names: Record<string, string> = {
        open: tr("Open", "Terbuka"), received: tr("Received", "Diterima"),
        cancelled: tr("Cancelled", "Dibatalkan"),
      };
      const badge = el("span", names[state] ?? state, "document-request-state");
      const stateCell = el("td");
      stateCell.append(badge);
      const due = el("td", typeof row["deadline"] === "string" ? String(row["deadline"]) : "—");
      due.className = "document-deadline";
      const assignee = row["assignee_id"];
      const assigned = assignee && typeof assignee === "object" && "display_name" in assignee ? String(assignee.display_name) : "—";
      line.append(stateCell, name, el("td", assigned), due, actions);
      body.append(line);
    }
    if (!docs.records.length) {
      const line = el("tr"),
        cell = el("td", tr("No file requests.", "Tidak ada permintaan berkas."));
      cell.colSpan = 5;
      line.append(cell);
      body.append(line);
    }
    count.textContent = String(docs.total);
    summary.textContent = docs.total
      ? offset + 1 + "–" + Math.min(offset + limit, docs.total) + " / " + docs.total
      : "0";
    prev.disabled = offset === 0;
    next.disabled = offset + limit >= docs.total;
  }
  const loadState = el("div", undefined, "document-load-state");
  loadState.setAttribute("role", "status");
  loadState.hidden = true;
  main.insertBefore(loadState, table);
  let shownQuery = "";
  let queriedText = "";
  async function refresh() {
    const seq = ++ticket;
    queriedText = search.value.trim();
    const query = JSON.stringify([folder, mode.value, queriedText, scope.value, offset]);
    if (shownQuery !== query) {
      shownQuery = query;
      body.replaceChildren();
      count.textContent = summary.textContent = "";
      prev.disabled = next.disabled = true;
      selection.hidden = true;
    }
    main.setAttribute("aria-busy", "true");
    loadState.textContent = tr("Loading…", "Memuat…");
    loadState.hidden = body.rows.length > 0;
    try {
      await loadPage(seq);
      if (!disposed && seq === ticket) loadState.hidden = true;
    } catch (error) {
      if (disposed || seq !== ticket) return;
      closeDetails();
      body.replaceChildren();
      count.textContent = summary.textContent = "";
      prev.disabled = next.disabled = true;
      selection.hidden = true;
      loadState.hidden = false;
      loadState.replaceChildren(el("span", errorMessage(error)),
        button(tr("Try again", "Coba lagi"), () => env.run(refresh), "erp-button"));
    } finally {
      if (!disposed && seq === ticket) main.setAttribute("aria-busy", "false");
    }
  }
  async function loadPage(seq: number) {
    const isRequests = mode.value === "requests";
    if (mode.value !== "active") {
      choosingDestination = false;
      choose.hidden = true;
    }
    title.textContent = folderName ? (mode.value === "active" ? folderName : folderName + " · " + collectionNames[mode.value]) : collectionNames[mode.value]!;
    for (const item of collections.querySelectorAll<HTMLButtonElement>("[data-collection]"))
      item.setAttribute("aria-pressed", String(item.dataset["collection"] === mode.value));
    layouts.hidden = isRequests;
    root.toggleAttribute("data-requests", isRequests);
    if (table.dataset["kind"] !== (isRequests ? "requests" : "files")) {
      const columns = isRequests
        ? [tr("Status", "Status"), tr("Request", "Permintaan"), tr("Assigned to", "Ditugaskan kepada"), tr("Due date", "Tenggat"), tr("Actions", "Tindakan")]
        : ["", tr("File", "Berkas"), tr("Folder", "Folder"), tr("Type", "Jenis"), tr("Modified", "Diubah"), tr("Size", "Ukuran")];
      headings.replaceChildren(...columns.map(label => el("th", label)));
      table.dataset["kind"] = isRequests ? "requests" : "files";
    }
    scope.hidden = isRequests;
    newRequest.hidden = !isRequests;
    uploadButton.hidden = mode.value !== "active";
    if (isRequests) {
      await requests(seq);
      return;
    }
    const active = mode.value !== "archive",
      domain: unknown[] = [
        ["active", "=", active],
        ["company_id", "=", company],
      ];
    if (folder) domain.push(["folder_id", "=", folder]);
    if (mode.value === "favorites") domain.push(["id", "in", Array.from(await readFavorites())]);
    if (disposed || seq !== ticket) return;
    const q = search.value.trim();
    if (q) {
      if (scope.value === "content") {
        if (q.length < 2) {
          body.replaceChildren();
          count.textContent = "";
          prev.disabled = next.disabled = true;
          summary.textContent = tr("Enter at least two characters.", "Masukkan minimal dua karakter.");
          return;
        }
        domain.push(["current_version_id.extraction_ids.text", "ilike", q]);
      } else domain.push(["name", "ilike", q]);
    }
    const page = await read(
      "documents.document",
      domain,
      { name: {}, mimetype: {}, file_size: {}, folder_id: { fields: { name: {} } }, write_date: {}, current_version_id: { fields: { attachment_id: {} } } },
      "write_date desc,id desc",
      limit,
      offset,
    );
    if (disposed || seq !== ticket) return;
    body.replaceChildren();
    total = page.total;
    count.textContent = new Intl.NumberFormat(env.editorLocale.lang.replace("_", "-")).format(total);
    if (page.records.some((row) => row["mimetype"] === "application/pdf")) {
      // Warm only settings. Each preview reads its attachment under the current user's rights.
      if (rendererWarmup === undefined && typeof window.requestIdleCallback === "function") {
        rendererWarmup = window.requestIdleCallback(() => {
          // The viewer also reports import failures when a user opens a file.
          void loadPdfRenderer().catch(() => { rendererWarmup = undefined; });
        });
      }
      const pending = viewerLimits();
      void pending.catch(() => { if (limits === pending) limits = undefined; });
    }
    updateSelection();
    for (const row of page.records) {
      const line = el("tr"),
        check = el("input");
      check.type = "checkbox";
      check.checked = selected.has(row.id);
      const head = relatedId(row["current_version_id"]);
      check.disabled = row["mimetype"] !== "application/pdf" || !head;
      check.setAttribute("aria-label", tr("Select", "Pilih") + " " + String(row["name"]));
      check.onchange = () => {
        if (check.checked && head) selected.set(row.id, head);
        else selected.delete(row.id);
        updateSelection();
      };
      const cell = el("td"),
        name = el("td");
      cell.append(check);
      const type = fileType(String(row["name"]), row["mimetype"], tr);
      const filename = button(String(row["name"]), () => {
        returnFocus = filename;
        env.run(() => inspect(row));
      }, "document-filename");
      line.dataset["id"] = String(row.id);
      line.toggleAttribute("data-inspected", inspected === row.id);
      const nameContent = el("div", undefined, "document-name-content");
      const mark = fileMark(type);
      nameContent.append(mark, filename);
      name.append(nameContent);
      const version = row["current_version_id"];
      const attachment =
        version && typeof version === "object" && "attachment_id" in version
          ? relatedId(version.attachment_id)
          : undefined;
      if (attachment) {
        const file = attachmentViewerFile({
          id: attachment,
          name: String(row["name"]),
          mimetype: String(row["mimetype"]),
        });
        if (file) {
          // Grid thumbnails use the same authorized route as the viewer, and only enter the network when visible.
          if (file.kind === "image" && typeof row["file_size"] === "number" && row["file_size"] <= 512 * 1024) {
            const image = el("img");
            image.alt = "";
            image.loading = "lazy";
            image.decoding = "async";
            image.dataset["thumbnail"] = file.url;
            image.onload = () => mark.classList.add("has-picture");
            image.onerror = () => image.remove();
            mark.append(image);
          }
          const label = tr("Preview", "Pratinjau") + " " + String(row["name"]);
          const show = button(
            "",
            () => openDocumentViewer({ rpc: env.rpc, dialogs: env.messages.dialogs, limits: viewerLimits }, [file]),
            "document-quick-preview",
          );
          show.title = label;
          show.setAttribute("aria-label", label);
          show.append(icon("zoom-in"));
          nameContent.append(show);
        }
      }
      const kind = el("td", type.label);
      kind.title = String(row["mimetype"] || "");
      const location = row["folder_id"];
      const locationName = location && typeof location === "object" && "name" in location ? String(location.name) : "";
      const folderCell = el("td", locationName || "—", "document-location");
      if (locationName) folderCell.prepend(icon("folder"));
      const updated = row["write_date"];
      const timestamp = typeof updated === "string" ? Date.parse(updated.replace(" ", "T").replace(/^(.*T[\d:.]+)$/, "$1Z")) : NaN;
      const modified = el("td", Number.isFinite(timestamp) ? dateFormat.format(timestamp) : "—", "document-modified");
      line.append(cell, name, folderCell, kind, modified, el("td", size(row["file_size"])));
      body.append(line);
    }
    loadImageThumbnails();
    if (!page.records.length) {
      const cell = el("td", undefined, "document-empty");
      cell.append(icon(search.value.trim() ? "search" : "folder-open"), el("strong",
        search.value.trim() ? tr("No matching files", "Tidak ada berkas yang cocok") : tr("No files in this selection.", "Tidak ada berkas dalam pilihan ini.")));
      if (search.value.trim()) cell.append(button(tr("Clear search", "Hapus pencarian"), () => {
        search.value = "";
        reset();
        search.focus();
      }, "erp-button"));
      cell.colSpan = 6;
      const line = el("tr");
      line.append(cell);
      body.append(line);
    }
    summary.textContent = total ? offset + 1 + "–" + Math.min(offset + limit, total) + " / " + total : "0";
    prev.disabled = offset === 0;
    next.disabled = offset + limit >= total;
  }
  let timer: ReturnType<typeof setTimeout> | undefined;
  function submitSearch() {
    clearTimeout(timer);
    if (search.value.trim() !== queriedText) reset();
  }
  search.oninput = event => {
    clearTimeout(timer);
    const input = event instanceof InputEvent ? event : undefined;
    if (input?.isComposing) return;
    if (!search.value || input?.inputType === "insertFromPaste" || (input?.data?.length ?? 0) > 1) submitSearch();
    else timer = setTimeout(submitSearch, 100);
  };
  search.addEventListener("compositionend", submitSearch);
  search.onkeydown = event => {
    if (event.key === "Enter" && !event.isComposing) {
      event.preventDefault();
      submitSearch();
    }
  };
  scope.onchange = reset;
  mode.onchange = reset;
  try {
    await Promise.all([folders.refresh(), refresh()]);
  } catch (error) {
    if (!disposed) env.notice(errorMessage(error));
  }
  return {
    dispose() {
      disposed = true;
      thumbnail?.abort();
      clearTimeout(timer);
      if (rendererWarmup !== undefined) window.cancelIdleCallback(rendererWarmup);
      signal.abort();
      inputs.clear();
      folders.dispose();
      rail.dispose();
      root.remove();
    },
  };
}
registerClientAction("documents.workspace", { create: workspace });

interface VersionAttachmentMeta {
  readonly attachmentId: number;
  readonly name: string;
  readonly mimetype: string;
}

/** Form widget that preserves the underlying field display while adding inline Preview and Download
 *  actions (backed by `openDocumentViewer`) for `documents.document` and `documents.version` forms,
 *  including when opened inside `x2many` dialogs from Project, Task, Sales, Purchase, Account, or HR. */
export function documentPreviewField(environment: WidgetEnvironment): WidgetHandle {
  const viewContext = environment.viewContext ?? "form";
  const base = resolveFieldWidget(environment.field.kind, viewContext).render({
    ...environment,
    field: { ...environment.field, widget: environment.field.kind },
  });
  if (viewContext !== "form") return base;

  const versionId = environment.field.kind === "many2one"
    ? relatedId(environment.value)
    : environment.model === "documents.version" && typeof environment.values?.["id"] === "number" && environment.values["id"] > 0
    ? environment.values["id"]
    : null;
  if (!versionId) return base;

  const tr = (en: string, id: string) => (environment.editorLocale?.lang?.startsWith("id") ? id : en);
  let disposed = false;
  let cached: Promise<VersionAttachmentMeta> | undefined;
  const loadVersionMeta = (): Promise<VersionAttachmentMeta> => {
    if (!cached) {
      cached = (async () => {
        const result = await environment.rpc.call(
          "documents.version",
          "web_read",
          {
            ids: [versionId],
            specification: {
              attachment_id: { fields: { display_name: {} } },
              name: {},
              mimetype: {},
            },
            context: environment.context,
          },
          environment.signal ? { signal: environment.signal } : undefined,
        );
        const rows = Array.isArray(result) ? result : [];
        const row = rows[0] && typeof rows[0] === "object" ? (rows[0] as Record<string, unknown>) : undefined;
        const attachmentId = relatedId(row?.["attachment_id"]);
        if (!attachmentId) throw new Error(tr("This document version has no file attached.", "Versi dokumen ini belum memiliki berkas."));
        const name = typeof row?.["name"] === "string" && row["name"]
          ? row["name"]
          : typeof environment.values?.["name"] === "string" && environment.values["name"]
          ? environment.values["name"]
          : "Document";
        const mimetype = typeof row?.["mimetype"] === "string"
          ? row["mimetype"]
          : typeof environment.values?.["mimetype"] === "string"
          ? environment.values["mimetype"]
          : "";
        return { attachmentId, name, mimetype };
      })().catch((error) => {
        cached = undefined;
        throw error;
      });
    }
    return cached;
  };

  const bar = el("div", undefined, "document-form-preview-actions");
  const previewBtn = button("", () => {
    const work = async () => {
      previewBtn.disabled = true;
      try {
        const meta = await loadVersionMeta();
        if (disposed || environment.signal?.aborted) return;
        const file = attachmentViewerFile({
          id: meta.attachmentId,
          name: meta.name,
          mimetype: meta.mimetype,
        });
        if (file && environment.messages?.dialogs) {
          openDocumentViewer(
            {
              rpc: environment.rpc,
              dialogs: environment.messages.dialogs,
              limits: () => readViewerLimits(environment.rpc),
              ...(environment.report ? { report: environment.report } : {}),
            },
            [file],
          );
          return;
        }
        window.open(`/erp/content/${meta.attachmentId}?download=true`, "_blank", "noopener");
      } catch (error) {
        if (!disposed && !environment.signal?.aborted) environment.report?.(error);
      } finally {
        if (!disposed) previewBtn.disabled = false;
      }
    };
    if (environment.run) environment.run(work);
    else void work();
  }, "erp-button document-form-preview-btn");
  previewBtn.append(icon("zoom-in"), el("span", tr("Preview", "Pratinjau")));

  const downloadBtn = button("", () => {
    const work = async () => {
      downloadBtn.disabled = true;
      try {
        const meta = await loadVersionMeta();
        if (disposed || environment.signal?.aborted) return;
        const link = document.createElement("a");
        link.href = `/erp/content/${meta.attachmentId}?download=true`;
        link.download = meta.name;
        link.rel = "noopener";
        link.click();
      } catch (error) {
        if (!disposed && !environment.signal?.aborted) environment.report?.(error);
      } finally {
        if (!disposed) downloadBtn.disabled = false;
      }
    };
    if (environment.run) environment.run(work);
    else void work();
  }, "erp-button document-form-download-btn");
  downloadBtn.append(icon("download"), el("span", tr("Download", "Unduh")));

  bar.append(previewBtn, downloadBtn);
  const host = base.node.querySelector<HTMLElement>(".field-value, .field-control") ?? base.node;
  host.append(bar);

  return {
    ...base,
    dispose() {
      disposed = true;
      bar.remove();
      base.dispose();
    },
  };
}

registerFieldWidget("documents.preview", {
  kinds: ["many2one", "char"],
  render: documentPreviewField,
});
