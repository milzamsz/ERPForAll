/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { clientLanguage, registerTranslations, t } from "@erpforall/client";

// Resolve at render time. An answer may be opened in a different language from its author.
const captions: Record<string, string> = {
  "AI Assistant": "Asisten AI",
  "Open {title}": "Buka {title}",
  "Copy answer": "Salin jawaban",
  "Copied": "Tersalin",
  "Copy unavailable. Select the answer to copy.": "Pilih teks jawaban untuk menyalinnya secara manual.",
  "View in Canvas Studio": "Lihat di Canvas Studio",
  "Close artifact": "Tutup hasil",
  "Show as tabs": "Tampilkan dalam tab",
  "Show chart and table together": "Tampilkan grafik dan tabel bersama",
  "Chart": "Grafik",
  "Table": "Tabel",
  "Dashboard": "Dasbor",
  "This view could not be saved to history.": "Pilihan tampilan ini gagal disimpan ke riwayat.",
  "Could not display this view. Ask for a fresh report.": "Tampilan ini tidak dapat dimuat. Minta laporan baru.",
  "This interactive view is unavailable. Ask for a fresh view or a text summary.": "Tampilan interaktif ini tidak tersedia. Minta tampilan baru atau ringkasan teks.",
  "Your interactive view is ready.": "Tampilan interaktif siap digunakan.",
  "Hour": "Jam",
  "Day": "Hari",
  "Week": "Minggu",
  "Month": "Bulan",
  "Quarter": "Kuartal",
  "Year": "Tahun",
  "Record count": "Jumlah data",
  "Record count by {fields}": "Jumlah data per {fields}",
  "Save insight": "Simpan wawasan",
  "Reset filters": "Atur ulang filter",
  "Search options…": "Cari pilihan…",
  "No matching options.": "Tidak ada pilihan yang sesuai.",
  "Clear selection": "Hapus pilihan",
  "Apply": "Terapkan",
  "Report note": "Catatan laporan",
  "Updating report…": "Memperbarui laporan…",
  "Bar chart": "Grafik batang",
  "Chart measure": "Metrik grafik",
  "Line chart": "Grafik garis",
  "View as table": "Tampilkan sebagai tabel",
  "Report views": "Tampilan laporan",
  "All": "Semua",
  "All groups": "Semua grup",
  "All matching records": "Semua data yang sesuai",
  "No matching records.": "Tidak ada data yang sesuai.",
  "Partial results": "Hasil sebagian",
  "Open source records": "Buka data sumber",
  "Source group for {title}": "Grup data sumber untuk {title}",
  "Previous": "Sebelumnya",
  "Next": "Berikutnya",
  "Step {step} of {total}": "Langkah {step} dari {total}",
  "to": "sampai",
  "{label} from": "{label} mulai",
  "{label} through": "{label} sampai",
  "Search this table": "Cari di tabel",
  "Search this table…": "Cari di tabel…",
  "Export CSV": "Ekspor CSV",
  "table-export": "tabel-ekspor",
  "{count} rows": "{count} baris",
  "{count} row": "{count} baris",
  "Col {index}": "Kolom {index}",
  "No columns defined.": "Tidak ada kolom yang didefinisikan.",
  "No data to display.": "Tidak ada data untuk ditampilkan.",
  "No rows match your search.": "Tidak ada baris yang sesuai pencarian.",

  "City": "Kota",
  "Country": "Negara",
  "Name": "Nama",
  "Reference": "Referensi",
  "Email": "Email",
  "Is a company": "Kontak ini adalah perusahaan",
  "Current email": "Email saat ini",
  "New email": "Email baru",
  "Company": "Perusahaan",
  "Company #{company}": "Perusahaan #{company}",
  "Contact": "Kontak",
  "Partner": "Mitra",
  "Product": "Produk",
  "Attachment": "Lampiran",
  "Customer": "Pelanggan",
  "Quantity": "Jumlah",
  "Amount": "Nominal",
  "Amount total": "Total nominal",
  "Total amount": "Total nominal",
  "Expiration": "Tanggal berakhir",
  "Currency": "Mata uang",
  "Active": "Aktif",
  "Note": "Catatan",
  "Date": "Tanggal",
  "Period": "Periode",
  "Order date": "Tanggal pesanan",
  "Invoice date": "Tanggal faktur",
  "Order status": "Status pesanan",
  "Result": "Hasil",
  "Count": "Jumlah",
  "Sum": "Total",
  "Avg": "Rata-rata",
  "Min": "Minimum",
  "Max": "Maksimum",
  "Sale order": "Pesanan penjualan",
  "Purchase order": "Pesanan pembelian",
  "Journal entry": "Entri jurnal",
  "Create contact": "Buat kontak",
  "Update contact email": "Ubah email kontak",
  "Confirm": "Konfirmasi",
  "Approve": "Setujui",
  "Post": "Bukukan",
  "Summary": "Ringkasan",

  "Start in assistant": "Mulai di asisten",
  "Ask for this action in a new assistant message.": "Minta asisten menjalankan tindakan ini melalui pesan baru.",
  "Open form": "Buka formulir",
  "Find a record": "Cari data",
  "Find {model}": "Cari {model}",
  "Search": "Cari",
  "Searching…": "Mencari…",
  "Search failed.": "Pencarian gagal.",
  "Records": "Data",
  "Record IDs": "ID data",
  "Loading form…": "Memuat formulir…",
  "Running report…": "Menjalankan laporan…",
  "Preparing review…": "Menyiapkan pratinjau…",
  "Confirming action…": "Mengonfirmasi tindakan…",
  "Checking approval…": "Memeriksa persetujuan…",
  "The assistant could not complete this request.": "Asisten tidak dapat menyelesaikan permintaan ini.",
  "The ERP action service is unavailable.": "Layanan tindakan ERP tidak tersedia.",
  "Check the form and its current action.": "Periksa formulir dan tindakan yang dipilih.",
  "This control is no longer available. Ask for a new form.": "Tindakan ini tidak lagi tersedia. Minta formulir baru.",
  "Run report": "Jalankan laporan",
  "Review action": "Tinjau tindakan",
  "Review before confirming": "Periksa sebelum mengonfirmasi",
  "Confirm action": "Konfirmasi tindakan",
  "Edit": "Ubah",
  "Yes": "Ya",
  "No": "Tidak",
  "Open record": "Buka data",
  "View approval": "Lihat persetujuan",
  "Check approval": "Periksa persetujuan",
  "Action completed": "Tindakan selesai",
  "Awaiting approval": "Menunggu persetujuan",
  "Document pending approval": "Dokumen menunggu persetujuan",
  "Document approved": "Dokumen disetujui",
  "Document denied": "Dokumen ditolak",
  "Document cancelled": "Dokumen dibatalkan",
  "Closed": "Tertutup",
  "Expired": "Kedaluwarsa",
  "Denied": "Ditolak",
  "Incomplete": "Belum selesai",
  "Unavailable": "Tidak tersedia",

  "Check {field}.": "Periksa kolom {field}.",
  "Choose {field}.": "Pilih {field}.",
  "Choose valid records.": "Pilih data yang valid.",
  "Check the form.": "Periksa isian formulir.",
  "Unsupported assistant form field: {field}": "Kolom formulir {field} belum didukung oleh asisten.",
  "Invalid record name.": "Nama data tidak valid.",
  "Invalid search result.": "Hasil pencarian tidak valid.",
  "Form unavailable.": "Formulir tidak tersedia.",
  "Reopen the original conversation.": "Buka kembali percakapan awal.",
  "Reopen the assistant to check this action.": "Buka kembali asisten untuk memeriksa tindakan ini.",
  "Action unavailable.": "Tindakan tidak tersedia.",
  "Action failed.": "Tindakan gagal.",
  "Invalid action descriptor.": "Definisi tindakan tidak valid.",
  "Missing action result.": "Hasil tindakan tidak ditemukan.",
  "Invalid action preview.": "Pratinjau tindakan tidak valid.",
  "Cannot replace an interactive workflow.": "Alur kerja interaktif tidak dapat diganti.",
  "A revision cannot replace an action form.": "Revisi tidak dapat mengganti formulir tindakan.",
  "This assistant revision is out of date.": "Revisi asisten ini sudah tidak berlaku.",
  "Open this answer in Canvas to view the attachment.": "Buka jawaban ini di Canvas untuk melihat lampiran.",
  "Unable to display this component.": "Komponen ini tidak dapat ditampilkan.",
  "Reopen this answer in its original company.": "Buka kembali jawaban ini di perusahaan asalnya.",

  "Could not refresh this report.": "Laporan ini gagal diperbarui.",
  "Reopen this report to reload its filters.": "Buka kembali laporan ini untuk memuat ulang filter.",
  "Reopen this report in its current company.": "Buka kembali laporan ini di perusahaan yang aktif.",
  "Invalid filter value.": "Nilai filter tidak valid.",
  "The end date is before the start date.": "Tanggal akhir mendahului tanggal mulai.",
  "Choose an earlier end date.": "Pilih tanggal akhir yang lebih awal.",
  "Invalid report response.": "Respons laporan tidak valid.",
  "Invalid report cell.": "Nilai sel laporan tidak valid.",
  "Invalid report fields.": "Kolom laporan tidak valid.",
  "Invalid report query.": "Kueri laporan tidak valid.",
  "Invalid grouped report.": "Pengelompokan laporan tidak valid.",
  "Invalid group count.": "Jumlah grup tidak valid.",
  "Unsupported report visualization.": "Visualisasi laporan tidak didukung.",
  "Report column label is missing.": "Label kolom laporan tidak ditemukan.",
  "A report column is missing.": "Ada kolom laporan yang hilang.",
  "This result has no source domain.": "Filter data sumber tidak ditemukan.",
  "Missing grouped report value.": "Nilai grup laporan tidak ditemukan.",
  "This measure has no numeric chart value.": "Ukuran ini tidak memiliki nilai angka untuk grafik.",
  "This chart needs a numeric measure.": "Grafik ini memerlukan ukuran berupa angka.",
  "Invalid chart point.": "Titik grafik tidak valid.",
  "This metric needs an ungrouped result.": "Metrik ini memerlukan hasil tanpa pengelompokan.",
  "A dashboard needs one aggregate result.": "Dasbor memerlukan satu hasil agregat.",
  "The ERP result is missing a dashboard measure.": "Hasil ERP tidak memuat salah satu ukuran dasbor.",
  "The ERP result contains an invalid dashboard value.": "Hasil ERP memuat nilai dasbor yang tidak valid.",
  "Invalid assistant surface receipt.": "Respons tampilan asisten tidak valid.",
  "Invalid assistant surface queries.": "Kueri tampilan asisten tidak valid.",
  "An assistant component needs a qualified addon key and a renderer.": "Komponen asisten memerlukan kunci lengkap addon dan fungsi penampil.",
  "Duplicate assistant component.": "Komponen asisten sudah terdaftar.",
  "The assistant supports at most 64 addon components.": "Asisten mendukung hingga 64 komponen addon.",
  "This assistant component is unavailable. Check the installed addons.": "Komponen asisten ini tidak tersedia. Periksa addon yang terpasang.",
  "This report is missing its authorized ERP source.": "Sumber data ERP yang diizinkan untuk laporan ini tidak ditemukan.",
  "Invalid or unsupported assistant surface. Check the layout, ERP sources and installed addons.":
    "Tampilan asisten tidak valid atau belum didukung. Periksa tata letak, sumber data ERP, dan addon yang terpasang.",
};
registerTranslations("id", captions);

/** Each answer can use its own language. Never switch the shell or other mounted views. */
export function translator(lang?: string): typeof t {
  if (!lang || lang === clientLanguage()) return t;
  return (source, values = {}) => {
    const text = lang === "id_ID" && Object.hasOwn(captions, source) ? captions[source]! : source;
    return text.replace(/\{([a-z_][a-z0-9_]*)\}/g, (_, key: string) => {
      if (!Object.hasOwn(values, key)) throw new Error("Missing assistant caption value.");
      return String(values[key]);
    });
  };
}

export function readable(key: string): string {
  return key.replaceAll("_", " ").replace(/^./, c => c.toUpperCase());
}

/** Only translate known ERP captions. Never use user text or record values as translation templates. */
export function fieldLabel(label: string, t = translator()): string {
  switch (label) {
    case "Hour": return t("Hour");
    case "Day": return t("Day");
    case "Week": return t("Week");
    case "Month": return t("Month");
    case "Quarter": return t("Quarter");
    case "Year": return t("Year");
    case "Chart": return t("Chart");
    case "Table": return t("Table");
    case "Dashboard": return t("Dashboard");
    case "City": return t("City");
    case "Country id": case "Country": return t("Country");
    case "Name": return t("Name");
    case "Reference": return t("Reference");
    case "Email": return t("Email");
    case "Is company": return t("Is a company");
    case "Expected email": return t("Current email");
    case "New email": return t("New email");
    case "Company id": case "Company": return t("Company");
    case "Contact": return t("Contact");
    case "Partner id": case "Partner": return t("Partner");
    case "Product id": case "Product": return t("Product");
    case "Attachment": return t("Attachment");
    case "Customer id": case "Customer": return t("Customer");
    case "Quantity": return t("Quantity");
    case "Amount": return t("Amount");
    case "Amount total": return t("Amount total");
    case "Expiration": case "Validity date": return t("Expiration");
    case "Currency id": case "Currency": return t("Currency");
    case "Active": return t("Active");
    case "Note": return t("Note");
    case "Date": return t("Date");
    case "Period": return t("Period");
    case "Date order": case "Order Date": case "Order date": return t("Order date");
    case "Invoice Date": case "Invoice date": return t("Invoice date");
    case "Order Status": case "Order status": return t("Order status");
    case "Result": return t("Result");
    case "Count": return t("Count");
    case "Sum": return t("Sum");
    case "Avg": return t("Avg");
    case "Min": return t("Min");
    case "Max": return t("Max");
    default: return label;
  }
}

export function modelLabel(model: string, t = translator()): string {
  switch (model) {
    case "res.partner": return t("Contact");
    case "res.company": return t("Company");
    case "product.product": return t("Product");
    case "ir.attachment": return t("Attachment");
    case "sale.order": return t("Sale order");
    case "purchase.order": return t("Purchase order");
    case "account.move": return t("Journal entry");
    default: return readable(model.replaceAll(".", " "));
  }
}

export function actionLabel(method: string): string {
  const caption = readable(method.replace(/^(?:action|button)_/, "") || method);
  switch (caption) {
    case "Create setup contact": return t("Create contact");
    case "Update setup contact email": return t("Update contact email");
    case "Confirm": return t("Confirm");
    case "Approve": return t("Approve");
    case "Post": return t("Post");
    case "Summary": return t("Summary");
    default: return caption;
  }
}

export function actionError(message: unknown): string {
  switch (message) {
    case "erp.ai.ui_invalid: Check the form and its current action.":
      return t("Check the form and its current action.");
    case "erp.ai.ui_unavailable: This control is no longer available. Ask for a new form.":
      return t("This control is no longer available. Ask for a new form.");
    case "The assistant could not complete this request.": return t("The assistant could not complete this request.");
    case "The ERP action service is unavailable.": return t("The ERP action service is unavailable.");
    default: return typeof message === "string" && message ? message : t("Action unavailable.");
  }
}

export function operationStatus(status: string): string {
  switch (status) {
    case "completed": return t("Action completed");
    case "awaiting_approval": return t("Awaiting approval");
    case "document_pending": return t("Document pending approval");
    case "document_approved": return t("Document approved");
    case "document_denied": return t("Document denied");
    case "document_cancelled": return t("Document cancelled");
    case "expired": return t("Expired");
    case "denied": return t("Denied");
    case "closed": return t("Closed");
    case "incomplete": return t("Incomplete");
    case "unavailable": return t("Unavailable");
    default: return readable(status);
  }
}
