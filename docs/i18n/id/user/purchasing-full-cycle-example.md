---
schema: 1
id: user/purchasing-full-cycle-example
title: "Contoh Full Cycle Pembelian: Procure-to-Pay End-to-End"
description: "Ikuti satu transaksi Pembelian lengkap dari Blanket Agreement dan perbandingan RFQ Alternatif, konfirmasi PO, penerimaan parsial dengan backorder, tagihan pemasok 3-way match, pelunasan, hingga retur pemasok."
audience: "functional"
kind: "tutorial"
module: "purchase"
version: "next"
lang: "id"
source_hash: "5408ea310845e18f5853c70cd14033f03ffe3e17dcef5c616451264469d69bb5"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Contoh Full Cycle Pembelian: Procure-to-Pay End-to-End

Studi kasus ini menelusuri satu siklus pengadaan menyeluruh lintas modul **Purchase**, **Inventory**, dan **Accounting**—mulai dari Perjanjian Pembelian (Blanket Order), perbandingan RFQ Alternatif, penerimaan parsial dengan backorder di gudang, Tagihan Pemasok dengan 3-Way Match, pembayaran bank, hingga retur barang cacat ke pemasok.

<a id="scenario-overview"></a>
## Skenario Bisnis dan Data Awal

| Parameter | Nilai Studi Kasus |
| --- | --- |
| **Blanket Agreement** | `PA00001` (`PT Global Komponen Indonesia`, `[ELK-MON24] Monitor 24 inci`, Qty `20` @ `$120.00`) |
| **RFQ / PO Pemenang** | `PO00023` (`Baja Sentosa Abadi`, `[ELK-MON24] Monitor 24 inci`, Qty `10` @ `$50.00` = `$500.00`) |
| **RFQ Alternatif** | `PO00024` (`PT Global Komponen Indonesia`) dibandingkan berdampingan sebelum menetapkan `PO00023` |
| **Penerimaan Gudang** | Penerimaan parsial `Main/IN/00026` (`6` unit) + Backorder `Main/IN/00027` (`4` unit) = `10` diterima |
| **Tagihan & Pembayaran** | `BILL/2026/11/0022` (`$500.00`, `Purchase Match: Matched`) dilunasi lewat `PBNK1/2026/00032` |
| **Kasus Retur** | `1` monitor cacat dikembalikan ke pemasok lewat `Main/OUT/00024` |

<a id="step-1-agreement-and-alternatives"></a>
## Langkah 1: Membuat Perjanjian Pembelian dan Membandingkan RFQ Alternatif

1. **Buat Blanket Agreement (`PA00001`)**:
   * Buka **Purchase → Orders → Purchase Agreements** lalu klik **New**.
   * Pilih **Vendor** `PT Global Komponen Indonesia`, tambahkan `[ELK-MON24] Monitor 24 inci` sebanyak `20` unit @ `$120.00`, klik **Save**, lalu **Confirm**.
2. **Buat RFQ (`PO00023`) dan Penawaran Pembanding (`PO00024`)**:
   * Buka **Purchase → Orders → Requests for Quotation → New**.
   * Pilih **Vendor** `Baja Sentosa Abadi`, tambahkan `[ELK-MON24] Monitor 24 inci`, **Quantity** `10`, **Unit Price** `$50.00` (Total `$500.00`), lalu klik **Save** (`PO00023`).
   * Klik **Alternative**, pilih pemasok dalam perusahaan yang sama (`PT Global Komponen Indonesia`), dan bentuk **`PO00024`**.
   * Buka **Compare Product Lines** untuk membandingkan harga satuan kedua pemasok berdampingan sebelum memilih `PO00023`.

![Perjanjian Pembelian Blanket Agreement PA00001 terkonfirmasi mencatat kuantitas target dan harga kontrak.](../../../assets/user-manual/purchasing/purchase-agreement.webp)

![Tampilan perbandingan RFQ Alternatif membandingkan PO00023 dengan PO00024 secara berdampingan untuk menentukan pemenang.](../../../assets/user-manual/purchasing/compare-alternatives.webp)

<a id="step-2-confirm-po"></a>
## Langkah 2: Mengonfirmasi Pesanan Pembelian (`PO00023`)

1. Buka RFQ pemenang **`PO00023`** (`$500.00`, di bawah batas persetujuan ganda `$5,000`) lalu klik **Confirm Order**.
2. Periksa hasil langsungnya:
   * Status berubah dari **RFQ** menjadi **Purchase Order**.
   * ERPForAll mengunci pemasok dan mata uang serta membentuk dokumen penerimaan **`Main/IN/00026`** (`Vendors → Main/Stock`, Demand `10`) pada tombol pintar **`1 Receipt`**.

![Pesanan Pembelian PO00023 terkonfirmasi dengan status Purchase Order dan tombol pintar 1 Receipt menuju Main/IN/00026.](../../../assets/user-manual/purchasing/confirmed-po.webp)

<a id="step-3-partial-receipt-backorder"></a>
## Langkah 3: Menerima Kiriman Parsial dan Memvalidasi Backorder

Misalkan pada pengiriman pertama hanya tiba `6` dari `10` monitor:

1. Klik **`1 Receipt`** pada `PO00023` untuk membuka **`Main/IN/00026`**.
2. Buka tab **Detailed Operations**, ubah **Quantity / Done** menjadi **`6`**, lalu klik **Validate**.
3. Pada dialog **Remaining demand**, pilih **Create Backorder**.
   * `Main/IN/00026` menjadi **Done** (`+6` unit masuk ke `Main/Stock`).
   * ERPForAll membentuk backorder **`Main/IN/00027`** (`Ready`, Demand `4`, `Back Order of Main/IN/00026`).
   * Kembali ke `PO00023`, terlihat **Received Qty = `6`** dan **`2 Receipt`**.
4. Saat sisa `4` unit tiba, buka **`Main/IN/00027`**, verifikasi `4` unit, lalu klik **Validate**.
   * `PO00023` diperbarui menjadi **Received Qty = `10`** dengan status tagihan **Waiting Bills**.

![Dialog Remaining demand saat memvalidasi 6 dari 10 unit pada Main/IN/00026 sehingga membentuk backorder Main/IN/00027.](../../../assets/user-manual/purchasing/backorder-dialog.webp)

<a id="step-4-vendor-bill-3way"></a>
## Langkah 4: Membuat dan Mengonfirmasi Tagihan Pemasok 3-Way Match (`BILL/2026/11/0022`)

1. Pada `PO00023` (kini `Received Qty = 10`), klik **Create Bill**.
2. ERPForAll membuat draf Tagihan Pemasok yang tertaut via **`1 Purchase Orders`** berisi:
   * `10` unit × `$50.00` = **`$500.00`**
   * **Purchase Match: `Matched`** (Dipesan `10` = Diterima `10` = Ditagih `10` pada Three-Way Matching).
3. Isi **Bill Date** (misalnya `11/26/2026`) dan **Vendor Invoice Number** sesuai faktur pemasok, lalu klik **Confirm** untuk memposting **`BILL/2026/11/0022`**.
   * Akuntansi mencatat **Debit Persediaan / Pembelian `$500.00`** / **Kredit Utang Usaha `$500.00`**.
   * Pada `PO00023`, **Billed Qty = `10`** dan status menjadi **Fully Billed**.

![Draf Tagihan Pemasok dari PO00023 menampilkan Purchase Match: Matched atas kuantitas dipesan, diterima, dan ditagih.](../../../assets/user-manual/purchasing/vendor-bill-3way-match.webp)

<a id="step-5-pay-vendor"></a>
## Langkah 5: Melunasi Tagihan Pemasok (`PBNK1/2026/00032`)

1. Pada tagihan terposting **`BILL/2026/11/0022`**, klik **Register Payment**.
2. Pilih `Main Bank` di **Journal**, pastikan **Amount** sebesar `$500.00`, lalu klik **Pay**.
3. Verifikasi tagihan lunas:
   * Lencana status menunjukkan **PAID** dengan **Amount Due = `$0.00`**, tertaut ke **`PBNK1/2026/00032`**.
   * Akuntansi mencatat **Debit Utang Usaha `$500.00`** / **Kredit Outstanding Payments `$500.00`**. Dana keluar dari `Main Bank` saat Anda [mencocokkan pembayaran dengan baris mutasi bank](accounting-bank-reconciliation.md).

![Tagihan Pemasok BILL/2026/11/0022 berstatus PAID dengan Amount Due $0.00 dan tautan pembayaran PBNK1/2026/00032.](../../../assets/user-manual/purchasing/vendor-bill-paid.webp)

<a id="step-6-return-and-reporting"></a>
## Langkah 6: Memproses Retur ke Pemasok (`Main/OUT/00024`) dan Audit Laporan

Jika `1` monitor dari kiriman kedua (`Main/IN/00027`) tidak lolos inspeksi:

1. Buka dokumen penerimaan selesai **`Main/IN/00027`** (`Done`) lalu klik **Return**.
2. ERPForAll membuat draf pengiriman balik **`Main/OUT/00024`** (`Return of Main/IN/00027`, `Main/Stock → Vendors`).
3. Atur **Demand** pada baris perpindahan stok menjadi **`1`**, klik **Confirm**, lalu klik **Validate** untuk mengirim barang rusak kembali ke pemasok (`-1` unit dari `Main/Stock`).
4. Saat pemasok memberikan kredit, buka tagihan terposting **`BILL/2026/11/0022`**, klik **Credit Note**, lalu pilih **Partial Refund**. Sisakan **`1`** unit dan klik **Confirm**. Pesanan `PO00023` kini menampilkan **Billed Qty = `9`** dan **Fully Billed**. Pengembalian yang dibuat lewat `Accounting → Vendors → Refunds` tidak tertaut ke pesanan.

<a id="full-cycle-audit-table"></a>
## Ringkasan Rantai Dokumen dan Dampak Stok/Keuangan

| Tahap | Referensi Dokumen | Modul | Perubahan Stok (`Main/Stock`) | Dampak Akuntansi |
| --- | --- | --- | --- | --- |
| 1. Blanket & Alt RFQ | `PA00001`, `PO00023` / `PO00024` | Purchase | `0` | Belum ada |
| 2. Konfirmasi PO | `PO00023` (Purchase Order) | Purchase | `0` (`10` masuk) | Komitmen Anggaran AVC (bila aktif) |
| 3a. Penerimaan Parsial | `Main/IN/00026` (Done) | Inventory | **`+6` unit** | Penerimaan persediaan |
| 3b. Penerimaan Backorder | `Main/IN/00027` (Done) | Inventory | **`+4` unit** | Penerimaan persediaan |
| 4. Tagihan Pemasok | `BILL/2026/11/0022` (Posted) | Accounting | `0` | Dr Pembelian/Stok `$500.00` / Cr Utang `$500.00` |
| 5. Pembayaran Pemasok | `PBNK1/2026/00032` (Paid) | Accounting | `0` | Dr Utang Usaha `$500.00` / Cr Outstanding Payments `$500.00` |
| 6. Pengiriman Retur | `Main/OUT/00024` (Done) | Inventory | **`-1` unit** | Pengeluaran retur persediaan |
| **Posisi Akhir Bersih** | — | **Semua** | **`+9` unit bersih disimpan** | **`$500.00` lunas (menunggu refund pemasok `$50.00`)** |

Audit total belanja pemasok di **Purchase → Reporting → Purchase Report**, **Purchases by Product**, dan **Purchase Pivot & Graph**.

![Purchase Report memastikan belanja ke Baja Sentosa Abadi terangkum rapi dengan drill-down ke PO00023.](../../../assets/user-manual/purchasing/purchase-report.webp)
