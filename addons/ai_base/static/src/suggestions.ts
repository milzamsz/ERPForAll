/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
type Suggestion = readonly [label: string, draft: string];
interface Topic { title: string; items: readonly Suggestion[] }

// Only allowlisted topics and an ISO period enter the draft. Never interpolate a
// record title, filter, table cell, or an arbitrary action label into a prompt.
const reports = new Map<string, readonly Suggestion[]>([
  ["Cash Flow Statement", [
    ["Telusuri perubahan kas", "Rekonsiliasi saldo awal, arus bersih dan saldo akhir kas."],
    ["Cek arus yang belum terklasifikasi", "Cari arus kas yang belum terklasifikasi. Jelaskan cara memeriksa akun lawannya."],
  ]],
  ["Balance Sheet", [
    ["Cek keseimbangan neraca", "Bandingkan aset dengan liabilitas ditambah ekuitas. Telusuri selisih bila ada."],
    ["Jelaskan perubahan modal kerja", "Bandingkan aset lancar dan kewajiban lancar dengan akhir periode sebelumnya."],
  ]],
  ["Deferral Balances", [
    ["Periksa sisa pengakuan", "Cocokkan nilai awal, pengakuan yang sudah diposting, dan sisa tiap jenis penangguhan."],
    ["Cari jadwal tertunda", "Cari periode pengakuan yang sudah jatuh tempo dan belum diposting."],
  ]],
]);
const modules = new Map<string, Topic>([
  ["account", { title: "Keuangan", items: [
    ["Piutang jatuh tempo", "Kelompokkan piutang terbuka menurut umur dan tunjukkan dasar perhitungannya."],
    ["Perubahan pengeluaran", "Bandingkan pengeluaran dua bulan terakhir per akun dan sebutkan penyebab yang bisa diverifikasi."],
  ] }],
  ["crm", { title: "CRM", items: [
    ["Peluang tanpa tindak lanjut", "Cari peluang terbuka tanpa aktivitas berikutnya dan sarankan prioritas tindak lanjut."],
    ["Konversi per tahap", "Tampilkan rasio konversi per tahap untuk kuartal ini dan jelaskan pembaginya."],
  ] }],
  ["sale", { title: "Penjualan", items: [
    ["Tren omzet bulanan", "Tampilkan grafik penjualan terkonfirmasi per bulan tahun ini."],
    ["Pesanan yang perlu ditagih", "Kelompokkan pesanan yang siap ditagih berdasarkan usia pesanan."],
  ] }],
  ["stock", { title: "Persediaan", items: [
    ["Risiko kehabisan stok", "Cari produk di bawah batas minimum dan cek penerimaan yang sudah dijadwalkan."],
    ["Pengiriman terlambat", "Ringkas pengiriman yang melewati jadwal per gudang."],
  ] }],
  ["project", { title: "Proyek", items: [
    ["Tenggat terdekat", "Ringkas pekerjaan terbuka yang jatuh tempo dalam tujuh hari ke depan."],
    ["Pekerjaan terhambat", "Kelompokkan tugas yang terhambat menurut proyek dan sebutkan dependensinya."],
  ] }],
  ["hr", { title: "SDM", items: [
    ["Progres rekrutmen", "Ringkas jumlah lamaran aktif per tahap tanpa identitas pelamar."],
    ["Progres onboarding", "Ringkas jumlah tugas onboarding yang lewat tenggat per departemen tanpa menyebut nama."],
  ] }],
  ["helpdesk", { title: "Helpdesk", items: [
    ["Tiket prioritas", "Kelompokkan tiket terbuka berdasarkan prioritas dan umur tanpa menyertakan isi percakapan."],
    ["Beban per tim", "Bandingkan jumlah tiket masuk dan selesai per tim minggu ini."],
  ] }],
]);

export function suggestions(model?: string): Topic {
  const screen = document.querySelector<HTMLElement>(".report-screen");
  const name = screen?.querySelector(".report-table")?.getAttribute("aria-label") ?? "";
  const items = reports.get(name);
  const period = screen?.dataset["reportPeriod"];
  if (items && period && /^(?:\d{4}-\d{2}-\d{2}\/)?\d{4}-\d{2}-\d{2}$/.test(period)) {
    const title = name + " · " + period.replace("/", " – ");
    return { title, items: items.map(([label, draft]) =>
      [label, title + ". " + draft + " Rujuk sumber yang bisa saya buka. Jika datanya tidak tersedia, jelaskan batasannya."]) };
  }
  if (screen) return { title: "Laporan", items: [
    ["Langkah rekonsiliasi", "Bantu saya menyusun langkah rekonsiliasi. Tanyakan cakupan perusahaan, laporan dan tanggal terlebih dahulu."],
  ] };
  return modules.get(model?.split(".")[0] ?? "") ?? { title: "Mulai di sini", items: [
    ["Ringkasan aktivitas", "Ringkas aktivitas saya yang jatuh tempo hari ini dan sebutkan sumbernya."],
    ["Buat analisis", "Bantu saya memilih metrik dan grafik. Tanyakan tujuan dan periode analisis dahulu."],
  ] };
}
