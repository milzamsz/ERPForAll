---
schema: 1
id: user/accounting-full-cycle-example
title: "Contoh Full Cycle Akuntansi: Record-to-Report End-to-End"
description: "Ikuti satu siklus periode Akuntansi lengkap dari entri jurnal manual dan pembalikannya, faktur pelanggan dengan pembayaran parsial/penuh, nota kredit, tagihan pemasok, rekonsiliasi bank, hingga verifikasi laporan keuangan."
audience: "functional"
kind: "tutorial"
module: "account"
version: "next"
lang: "id"
source_hash: "b0d5cd5623a1e5c2d5dc233c28c83fa50393ce82921e114bdf8876b56eceda49"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Contoh Full Cycle Akuntansi: Record-to-Report End-to-End

Studi kasus ini memeragakan siklus **Record-to-Report** lengkap di ERPForAll—dimulai dari entri jurnal manual dan pembalikannya, berlanjut ke faktur Piutang (AR), pelunasan parsial/penuh, dan nota kredit, tagihan Utang (AP) dan pembayaran pemasok, rekonsiliasi rekening koran bank, hingga verifikasi akhir pada Neraca Saldo, Neraca, Laba Rugi, Buku Besar, Arus Kas, dan Laporan Pajak.

<a id="scenario-overview"></a>
## Skenario Periode dan Daftar Dokumen

| Tahap Siklus | Referensi Dokumen | Nominal & Ketentuan Utama |
| --- | --- | --- |
| **1. Jurnal Manual & Balik** | `GEN/2026/11/0003` → Balik `GEN/2026/11/0004` | `$100.00` (Dr `511000 Purchased Supplies` / Cr `101200 Petty Cash`, lalu dibalik) |
| **2. Faktur Pelanggan + Cicil/Lunas** | `INV/2026/00025` (`PT Sinar Abadi Elektronik`) | `2 × $150.00` + `VAT 11%` (`$33.00`) = `$333.00` → Parsial `$100.00` (`PBNK1/2026/00028`) + Pelunasan `$233.00` (`PBNK1/2026/00029`) |
| **3. Nota Kredit Pelanggan** | `RINV/2026/00003` | Pembalikan penuh `$333.00` merujuk `INV/2026/00025` |
| **4. Tagihan & Pembayaran Pemasok** | `BILL/2026/11/0021` (`Baja Sentosa Abadi`) | `1 × $200.00` = `$200.00` → Lunas penuh (`PAID`, sisa `$0.00`) |
| **5. Rekening Koran & Rekonsiliasi** | Rekening koran (`Main Bank`, `$100.00`) → `BNK1/2026/00012` | Mutasi cocok dengan pembayaran `PBNK1/2026/00028` (`RECONCILED`, rekening koran diposting otomatis) |
| **6. Laporan Tutup Buku** | `Trial Balance`, `Balance Sheet`, `P&L`, `General Ledger`, `Cash Flow`, `Tax Report` | Terverifikasi seimbang (`Debit = Kredit`), drill-down, dan diekspor ke PDF & XLSX |

<a id="step-1-manual-je"></a>
## Langkah 1: Memposting dan Membalik Jurnal Manual (`GEN/2026/11/0003`)

1. Buka **Accounting → More → Accounting → Journal Entries** lalu klik **New**.
2. Isi **Journal** (`Miscellaneous Operations`), **Date**, **Company**, dan **Reference** (`Penyesuaian Perlengkapan Bulanan`).
3. Tambahkan **Journal Items** seimbang:
   * Debit `511000 Purchased Supplies` **`$100.00`**
   * Kredit `101200 Petty Cash` **`$100.00`**
4. Klik **Save** lalu **Post** (`GEN/2026/11/0003`).
5. Klik **Reverse Entry**, periksa tanggal lalu klik **Reverse** untuk membuat dan memposting pembalikan tertaut **`GEN/2026/11/0004`** (Dr `101200 Petty Cash` `$100.00` / Cr `511000 Purchased Supplies` `$100.00`). Hasil bersihnya `$0.00` dengan jejak audit lengkap.

![Entri jurnal manual terposting GEN/2026/11/0003 dengan baris debit/kredit seimbang dan tombol Reverse Entry.](../../../assets/user-manual/accounting/posted-journal-entry.webp)

<a id="step-2-ar-invoice-partial-full"></a>
## Langkah 2: Menerbitkan Faktur Pelanggan, Pembayaran Parsial/Penuh, dan Nota Kredit

1. Buka **Accounting → Customers → Invoices → New**, pilih `PT Sinar Abadi Elektronik`, tambahkan `2` unit @ `$150.00` dengan pajak `VAT 11% (Sales)` (`$33.00` → total **`$333.00`**), klik **Save**, lalu **Confirm** (`INV/2026/00025`).
2. Untuk pembayaran sebagian, klik **Register Payment**, pilih `Main Bank`, isi **Amount** sebesar **`$100.00`** dan pilih **Keep open** untuk sisa **`$233.00`**. Klik **Pay** (`PBNK1/2026/00028`). Periksa **Amount Due = `$233.00`**.
3. Klik **Register Payment** lagi untuk melunasi sisa **`$233.00`** lalu klik **Pay** (`PBNK1/2026/00029`). Faktur **`INV/2026/00025`** berstatus **PAID** (`Amount Due = $0.00`, `2 Payments`). Kedua pembayaran berada di `101300 Outstanding Receipts` sampai dana muncul pada rekening koran.
4. **Nota Kredit (`RINV/2026/00003`)**: Klik **Credit Note**, isi alasan pembalikan, lalu konfirmasi untuk memposting **`RINV/2026/00003`** (`$333.00`).

![Faktur Pelanggan terposting INV/2026/00025 menampilkan $300.00 dasar pajak, $33.00 VAT 11%, dan total $333.00.](../../../assets/user-manual/accounting/customer-invoice-posted.webp)

![Dialog Register Payment mencatat pembayaran parsial $100.00 dengan sisa $233.00 tetap terbuka.](../../../assets/user-manual/accounting/register-payment-partial.webp)

![Faktur lunas INV/2026/00025 menampilkan lencana PAID, Amount Due $0.00, dan tombol pintar 2 Payments.](../../../assets/user-manual/accounting/customer-invoice-paid.webp)

<a id="step-3-ap-vendor-bill"></a>
## Langkah 3: Mencatat dan Melunasi Tagihan Pemasok (`BILL/2026/11/0021`)

1. Buka **Accounting → Vendors → Bills → New**, pilih `Baja Sentosa Abadi`, isi **Bill Date** dan **Vendor Invoice Number**, tambahkan `1` baris @ `$200.00`, klik **Save**, lalu **Confirm** (`BILL/2026/11/0021`).
2. Klik **Register Payment**, bayar `$200.00` dari `Main Bank`, dan pastikan tagihan berubah menjadi **PAID** dengan sisa `$0.00`. Pembayaran tetap di `101400 Outstanding Payments` sampai diproses bank.

![Tagihan Pemasok terposting BILL/2026/11/0021 untuk Baja Sentosa Abadi ($200.00) siap dibayar.](../../../assets/user-manual/accounting/vendor-bill-posted.webp)

<a id="step-4-bank-reconciliation"></a>
## Langkah 4: Merekonsiliasi Rekening Koran Bank (`BNK1/2026/00012`)

1. Buka **Accounting → More → Accounting → Bank Statements → New**, pilih `Main Bank`, tambahkan baris transaksi `$100.00`, lalu klik **Save** (pastikan **Computed Balance = `$100.00`**).
2. Buka **Accounting → More → Accounting → Bank Reconciliation**, pilih mutasi `$100.00` yang belum cocok, pilih pembayaran `PBNK1/2026/00028` di **Match Payment** lalu klik **Reconcile**.
3. Pastikan baris berstatus **RECONCILED** dan tertaut ke jurnal bank terposting **`BNK1/2026/00012`** yang memindahkan `$100.00` dari `101300 Outstanding Receipts` ke `101100 Main Bank Account`.

![Baris rekening koran terekon menampilkan lencana RECONCILED dan entri jurnal bank BNK1/2026/00012.](../../../assets/user-manual/accounting/bank-reconciled-line.webp)

<a id="step-5-verify-financial-statements"></a>
## Langkah 5: Tutup Buku, Audit, dan Ekspor Laporan Keuangan

Buka **Accounting → More → Reporting** untuk memverifikasi seluruh posting telah masuk rapi ke laporan keuangan:

1. **Trial Balance**: Pastikan **Total Debit = Total Kredit** (selisih bersih `$0.00` di seluruh akun).
2. **Balance Sheet & Profit and Loss**: Aktifkan perbandingan **Previous period** dan **Unfold all lines**; pastikan Aset = Liabilitas + Ekuitas serta Laba Bersih cocok dengan Laba Tahun Berjalan.
3. Di **General Ledger**, buka rincian `101100 Main Bank Account`. Untuk contoh ini hanya `$100.00` yang sudah dikonfirmasi rekening koran. Saldo `$233.00` di `101300 Outstanding Receipts` dan `$200.00` di `101400 Outstanding Payments` masih menunggu bank. Klik **Records behind** pada angka untuk membuka baris jurnal terposting lalu kembali melalui tautan navigasi.
4. **Cash Flow Statement, Partner Ledger, Aged Receivable/Payable & Tax Report**: Rekonsiliasi likuiditas akhir, periksa saldo piutang/utang mitra, dan cocokkan total pajak keluaran vs masukan.
5. Klik **PDF** dan **XLSX** untuk mengarsipkan paket laporan audit, lalu kunci periode dengan **Global Lock Date** di **Accounting → More → Configuration → Settings → Configure company accounting**.

![General Ledger terbuka pada akun 101100 Main Bank Account memungkinkan drill-down satu klik ke baris jurnal pendukung.](../../../assets/user-manual/accounting/general-ledger.webp)

<a id="full-cycle-journal-table"></a>
## Tabel Ringkasan Pencatatan Ganda (Double-Entry)

| Langkah | Dokumen | Akun Debit | Akun Kredit | Nominal |
| --- | --- | --- | --- | ---: |
| 1a. Jurnal Manual | `GEN/2026/11/0003` | `511000 Purchased Supplies` | `101200 Petty Cash` | `$100.00` |
| 1b. Jurnal Balik | `GEN/2026/11/0004` | `101200 Petty Cash` | `511000 Purchased Supplies` | `$100.00` |
| 2a. Faktur Pelanggan | `INV/2026/00025` | `Piutang Usaha` (`$333.00`) | `Pendapatan` (`$300.00`) + `PPN Keluaran` (`$33.00`) | `$333.00` |
| 2b. Bayar Parsial + Lunas | `PBNK1/2026/00028` & `00029` | `101300 Outstanding Receipts` (`$100 + $233`) | `Accounts Receivable` (`$333.00`) | `$333.00` |
| 2c. Nota Kredit | `RINV/2026/00003` | `Pendapatan` (`$300`) + `PPN Keluaran` (`$33`) | `Piutang Usaha` (`$333.00`) | `$333.00` |
| 3a. Tagihan Pemasok | `BILL/2026/11/0021` | `Beban / Persediaan` | `Utang Usaha` | `$200.00` |
| 3b. Bayar Pemasok | Pembayaran (`PAID`) | `Accounts Payable` | `101400 Outstanding Payments` | `$200.00` |
| 4. Rekonsiliasi Bank | `BNK1/2026/00012` | `101100 Main Bank Account` | `101300 Outstanding Receipts` | `$100.00` |

Lanjutkan ke [Contoh Full Cycle Budget Control (AVC), Controlling & Depresiasi Aset Tetap](accounting-budget-depreciation-full-cycle-example.md) untuk studi kasus kontrol anggaran, penyusutan aset, dan kapitalisasi CIP.
