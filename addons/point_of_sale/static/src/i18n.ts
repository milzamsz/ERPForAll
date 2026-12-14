/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
/**
 * Complete Indonesian (`id` / `id_ID`) translation catalog for POS Web terminal & promotion rejections.
 * Registered under base language `"id"` so both `id` and `id_ID` user profiles resolve consistently
 * without mixing English and Indonesian.
 */
import { registerTranslations, t } from "@erpforall/client";
import type { PromotionRejection } from "./wire.js";

const ID_CATALOG: Readonly<Record<string, string>> = {
  "Scan a different serial number for each unit.": "Pindai nomor seri yang berbeda untuk setiap unit.",
  "Serial number": "Nomor seri",
  "Lot number": "Nomor lot",
  // Navigation & header
  "POS Terminal": "Terminal Kasir",
  "Registers & Shifts": "Gerai & Shift",
  "Sell": "Jual",
  "Payment": "Pembayaran",
  "Receipt": "Struk",
  "Returns": "Retur",
  "Cash & Close": "Kas & Tutup Shift",
  "Sync Queue": "Antrean Kirim",
  "Devices": "Perangkat",
  "System print": "Cetak sistem",
  "Select the thermal printer in the system dialog. On iMin, enable the compatible Android print service first.": "Pilih printer termal di dialog sistem. Pada iMin, aktifkan layanan cetak Android yang sesuai terlebih dahulu.",
  "Previous products": "Produk sebelumnya",
  "Next products": "Produk berikutnya",
  "Diagnostics": "Diagnostik",
  "Restaurant": "Restoran",
  "Back to Registers": "Kembali ke Gerai",
  "Switch register": "Ganti gerai",
  "Finish the payment or cash movement, or remove its tenders before leaving.": "Selesaikan pembayaran atau mutasi kas, atau hapus metode pembayaran sebelum keluar.",
  "Device storage is unavailable. Complete or discard the cart before leaving POS.": "Penyimpanan perangkat tidak tersedia. Selesaikan atau kosongkan keranjang sebelum keluar dari POS.",
  "Device storage is unavailable. Complete or discard held carts before leaving POS.": "Penyimpanan perangkat tidak tersedia. Selesaikan atau buang keranjang tertahan sebelum keluar dari POS.",
  "No active registers in {company}.": "Tidak ada gerai aktif di {company}.",
  "Back to dashboard": "Kembali ke dasbor",
  "Fullscreen": "Layar Penuh",
  "Exit Fullscreen": "Keluar Layar Penuh",
  "Install POS App": "Pasang Aplikasi Kasir",
  "Refresh": "Muat Ulang",
  "Search": "Cari",
  "Cancel": "Batal",

  // Register & shift selector
  "Choose a register and shift": "Pilih gerai dan shift",
  "Select a register to open or resume a standalone shift.": "Pilih gerai untuk membuka atau melanjutkan shift kasir.",
  "Open Shift": "Buka Shift",
  "Resume Shift": "Lanjutkan Shift",
  "Shift": "Shift",
  "Schedule": "Jadwal",
  "Choose a shift": "Pilih shift",
  "Choose a shift for {register}": "Pilih shift untuk {register}",
  "Check shift times": "Periksa waktu shift",
  "Schedule Shift": "Jadwalkan Shift",
  "Manage Shifts": "Kelola Shift",
  "No shifts assigned to your account for this register.": "Belum ada shift yang ditugaskan ke akun Anda di gerai ini.",
  "Opening cash": "Kas awal",
  "Scheduled": "Terjadwal",
  "Open": "Terbuka",
  "Closed": "Tertutup",
  "Cashier": "Kasir",
  "Company": "Perusahaan",
  "Local queue pending: {count}": "Antrean lokal tertunda: {count}",
  "Online": "Terhubung",
  "Offline": "Tanpa Koneksi",
  "Updating prices…": "Memperbarui harga…",

  // Sell screen
  "Products": "Produk",
  "Product": "Produk",
  "Card": "Kartu",
  "Enter a return quantity within the remaining balance.": "Masukkan jumlah retur dalam batas saldo yang tersisa.",
  "Return this bundle in complete sets.": "Retur paket ini dalam satuan set lengkap.",
  "Choose options": "Pilih isi paket",
  "Add to cart": "Tambahkan ke keranjang",
  "Decrease quantity of {name}": "Kurangi jumlah {name}",
  "Increase quantity of {name}": "Tambah jumlah {name}",
  "Quantity of {name}": "Jumlah {name}",
  "POS menu": "Menu POS",
  "Pay": "Bayar",
  "Cart ({count})": "Keranjang ({count})",
  "Scan barcode or search product…": "Pindai barcode atau cari produk…",
  "Scan mode": "Mode pindai",
  "Scan product barcode": "Pindai barcode produk",
  "Scan loyalty card": "Pindai kartu member",
  "Scan voucher code": "Pindai kode voucer",
  "Refresh catalog": "Muat ulang katalog",
  "Item": "Barang",
  "Member Card": "Kartu Member",
  "Voucher": "Voucer",
  "Member": "Member",
  "Customer": "Pelanggan",
  "Hold Draft": "Tahan Draf",
  "Held Drafts ({count})": "Draf Tertahan ({count})",
  "Held drafts are stored on this device only.": "Draf tertahan hanya tersimpan di perangkat ini.",
  "Resume": "Lanjutkan",
  "Discard": "Buang",
  "Clear Cart": "Kosongkan",
  "Confirm Clear?": "Yakin Kosongkan?",
  "Promo code": "Kode promo",
  "Apply": "Terapkan",
  "Remove": "Hapus",
  "Customer & Member": "Pelanggan & Member",
  "Find member card or customer…": "Cari kartu member atau pelanggan…",
  "Posted points": "Poin tercatat",
  "Estimated earn": "Estimasi poin",
  "Gift": "Hadiah",
  "Subtotal": "Subtotal",
  "Discount": "Diskon",
  "Tax": "Pajak",
  "Total": "Total",
  "Pay {amount}": "Bayar {amount}",
  "No matching products.": "Produk tidak ditemukan.",
  "Cart is empty. Scan a barcode or pick a product.": "Keranjang masih kosong. Pindai barcode atau pilih produk.",
  "Gift-only items are added automatically by promotions.": "Item hadiah hanya ditambahkan otomatis oleh promo.",
  "Member card belongs to {owner}. Replace current customer?": "Kartu member milik {owner}. Ganti pelanggan saat ini?",
  "Replace customer": "Ganti pelanggan",
  "Keep current": "Pertahankan",
  "Redeem Points": "Tukar Poin",
  "Points to Voucher": "Poin ke Voucer",
  "Redeem Voucher": "Tukar Voucer",
  "Redeem": "Tukar",
  "Voucher issued from member points.": "Voucer berhasil diterbitkan dari poin member.",
  "Refresh Balance": "Segarkan Saldo",
  "Multiple products match \"{raw}\":": "Beberapa produk cocok dengan \"{raw}\":",
  "Remove code & continue cash": "Hapus kode & lanjut tunai",

  // Payment screen
  "1. Payment": "1. Pembayaran",
  "2. Confirm & Receive": "2. Konfirmasi & Terima",
  "Quick Amounts": "Nominal Cepat",
  "Amount due": "Sisa bayar",
  "Total paid": "Total dibayar",
  "Change": "Kembalian",
  "Cash": "Tunai",
  "Bank": "Transfer",
  "Issue customer invoice": "Terbitkan faktur pelanggan",
  "Select a customer before requesting an invoice.": "Pilih pelanggan sebelum menerbitkan faktur.",
  "Receive {amount}": "Terima {amount}",
  "Submitting…": "Mengirim…",
  "Exact": "Uang Pas",
  "Add Tender": "Tambah Pembayaran",
  "Enter the customer payment on the left and tap \"Add Tender\" ({remaining} remaining).": "Masukkan nominal pembayaran di kiri lalu tekan \"Tambah Pembayaran\" (sisa {remaining}).",
  "Voucher code": "Kode voucer",
  "Voucher amount": "Nominal voucer",
  "Reserve Voucher": "Kunci Voucer",
  "Release Voucher": "Lepas Voucer",
  "Vouchers require an online connection.": "Voucer memerlukan koneksi internet.",
  "Back to Cart": "Kembali ke Keranjang",
  "Offline mode: cash only": "Mode tanpa koneksi: hanya tunai",
  "Offline payment blocked": "Pembayaran tanpa koneksi diblokir",

  // Receipt & returns
  "Print": "Cetak",
  "Reprint": "Cetak Ulang",
  "DUPLICATE": "SALINAN",
  "*** TEST PRINT ***": "*** UJI CETAK ***",
  "Pending sync": "Menunggu sinkronisasi",
  "Awaiting manager review": "Menunggu tinjauan manajer",
  "Next Transaction": "Transaksi Berikutnya",
  "Open ERP Record": "Buka Catatan ERP",
  "No receipt selected.": "Belum ada struk yang dipilih.",
  "Payment recorded — ready for receipt print or next customer.": "Pembayaran tercatat — siap cetak struk atau lanjut pelanggan berikutnya.",
  "Paper width": "Lebar kertas",
  "Return Items": "Retur Barang",
  "Select a paid receipt to return items.": "Pilih struk lunas untuk melakukan retur barang.",
  "Remaining": "Tersisa",
  "Original receipt": "Struk asli",
  "Refund reason": "Alasan retur",
  "Return quantity": "Jumlah retur",
  "Refund method": "Metode pengembalian",
  "Issue refund voucher": "Terbitkan voucer retur",
  "Process Refund": "Proses Retur",
  "Lookup Receipt": "Cari Struk",

  // Cash & shift close
  "Cash In / Out": "Kas Masuk / Keluar",
  "Cash In": "Kas Masuk",
  "Cash Out": "Kas Keluar",
  "Amount": "Nominal",
  "Reason": "Alasan",
  "Enter a positive cash amount.": "Masukkan nominal kas yang lebih besar dari nol.",
  "Cash movements require browser storage to recover interrupted requests.": "Mutasi kas memerlukan penyimpanan browser agar permintaan yang terputus bisa dipulihkan.",
  "Cash movement updated in another tab. Check the cash events.": "Mutasi kas diperbarui di tab lain. Periksa riwayat kas.",
  "Check the cash events before clearing this expired attempt.": "Periksa riwayat kas sebelum menghapus percobaan yang sudah kedaluwarsa.",
  "I checked the cash events — clear attempt": "Saya sudah memeriksa riwayat kas — hapus percobaan",
  "Retry Movement": "Coba Lagi Mutasi Kas",
  "Payment refused by ERP.": "Pembayaran ditolak oleh ERP.",
  "Record Movement": "Catat Mutasi Kas",
  "Shift Summary & Close": "Ringkasan & Tutup Shift",
  "Close Shift": "Tutup Shift",
  "Sales": "Penjualan",
  "Refunds": "Retur",
  "Expected cash": "Kas seharusnya",
  "Counted cash": "Hitungan fisik kas",
  "Variance": "Selisih kas",
  "Closing note": "Catatan penutupan",
  "Variance exceeds tolerance. A Retail Manager must authorize closing with a note.": "Selisih melampaui batas toleransi. Manajer Retail harus menyetujui penutupan dengan catatan.",
  "Another cashier is operating this register.": "Kasir lain sedang menggunakan register ini.",
  "View Closing Journal": "Lihat Jurnal Penutupan",
  "Open Shift Summary": "Ringkasan Shift",
  "{count} open/unserved restaurant check(s) must be settled or served before closing.": "{count} pesanan restoran masih terbuka atau belum disajikan sebelum shift dapat ditutup.",
  "Shift closed.": "Shift berhasil ditutup.",

  // Sync queue statuses
  "Reference": "Referensi",
  "Status": "Status",
  "Action": "Tindakan",
  "Saved on device": "Tersimpan di perangkat",
  "Awaiting server confirmation": "Menunggu konfirmasi server",
  "Accepted": "Diterima",
  "Needs manager review": "Perlu tinjauan manajer",
  "Rejected": "Ditolak",
  "Check Status": "Periksa Status",
  "Accept Late Receipt": "Terima Struk Terlambat",
  "Reload Quote": "Perbarui Hitungan",
  "No queued transactions on this device.": "Tidak ada antrean transaksi di perangkat ini.",

  // Devices & diagnostics
  "Receipt Printer": "Printer Struk",
  "Kitchen Printers": "Printer Dapur",
  "Barcode Scanner": "Pemindai Barcode",
  "Test Print": "Uji Cetak",
  "Test Scan": "Uji Pindai",
  "Exit Test Scan": "Tutup Uji Pindai",
  "Last test scan: {value}": "Hasil uji pindai terakhir: {value}",
  "(scan a barcode now)": "(pindai barcode sekarang)",
  "Recent Print Jobs": "Riwayat Cetak Terakhir",
  "Register Events": "Riwayat Aktivitas Gerai",
  "Poll Events": "Muat Aktivitas",
  "Catalog age": "Usia katalog",
  "Queue depth": "Jumlah antrean",
  "Last ACK latency": "Latensi konfirmasi terakhir",
  "Last Request ID": "ID Permintaan terakhir",
  "Persistent storage": "Penyimpanan lokal",
  "Memory (offline cash blocked)": "Memori sementara (tunai tanpa koneksi diblokir)",
  "Pause new sales (drain mode)": "Jeda penjualan baru",
  "Resume sales": "Lanjutkan penjualan",

  // Promotion rejection reasons
  "Requires an online connection to verify shared promotion quota.": "Memerlukan koneksi internet untuk memeriksa kuota promo bersama.",
  "Attach an eligible member card to unlock this offer.": "Pasang kartu member yang memenuhi syarat untuk promo ini.",
  "Enter the required promotion code to activate this offer.": "Masukkan kode promo yang sesuai untuk mengaktifkan penawaran ini.",
  "This promotion's quota has been exhausted.": "Kuota promo ini sudah habis.",
  "Cart items or minimum spend/quantity threshold not yet met.": "Syarat produk atau batas minimum belanja/jumlah belum terpenuhi.",
  "Pay with an eligible payment method to apply this offer.": "Gunakan metode pembayaran yang memenuhi syarat untuk promo ini.",
  "No eligible payment amount or remaining subtotal for this offer.": "Belum ada nominal pembayaran atau subtotal yang memenuhi syarat promo ini.",
  "Offer did not produce a discount or gift for this basket.": "Promo tidak menghasilkan potongan atau hadiah untuk keranjang ini.",
};

let registered = false;
export function ensurePosTranslations(): void {
  if (registered) return;
  registered = true;
  registerTranslations("id", ID_CATALOG);
}

export function describeRejectionReason(rejection: PromotionRejection): string {
  switch (rejection.reason) {
    case "online_quota_required":
      return t("Requires an online connection to verify shared promotion quota.");
    case "member_required":
      return t("Attach an eligible member card to unlock this offer.");
    case "code_required":
      return t("Enter the required promotion code to activate this offer.");
    case "quota_exhausted":
      return t("This promotion's quota has been exhausted.");
    case "target_or_threshold_not_met":
      return t("Cart items or minimum spend/quantity threshold not yet met.");
    case "eligible_payment_required":
      return t("Pay with an eligible payment method to apply this offer.");
    case "no_eligible_payment_or_subtotal":
      return t("No eligible payment amount or remaining subtotal for this offer.");
    case "no_reward":
      return t("Offer did not produce a discount or gift for this basket.");
    default:
      return rejection.reason;
  }
}
