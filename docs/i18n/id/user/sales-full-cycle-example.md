---
schema: 1
id: user/sales-full-cycle-example
title: "Contoh Full Cycle Penjualan: Order-to-Cash End-to-End"
description: "Ikuti satu transaksi Penjualan lengkap dari Penawaran harga grosir, konfirmasi Pesanan Penjualan, pengiriman gudang, faktur, pelunasan pembayaran, hingga retur pelanggan dan nota kredit parsial."
audience: "functional"
kind: "tutorial"
module: "sale"
version: "next"
lang: "id"
source_hash: "1ed5166185f8b723f19154d3f1554e2c29a2aed5f8aab1930837d6d446698147"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Contoh Full Cycle Penjualan: Order-to-Cash End-to-End

Studi kasus ini menelusuri satu pesanan pelanggan nyata lintas modul **Sales**, **Inventory**, dan **Accounting** agar tim Anda dapat memverifikasi setiap perubahan status, pengurangan stok, posting faktur, pelunasan pembayaran, hingga retur barang dan nota kredit parsial secara menyeluruh.

<a id="scenario-overview"></a>
## Skenario Bisnis dan Data Awal

| Parameter | Nilai Studi Kasus |
| --- | --- |
| **Pelanggan (Customer)** | `PT Sumber Makmur Sejahtera` |
| **Daftar Harga (Pricelist)** | `Harga Grosir` |
| **Produk Utama** | `Meja Kerja (Kayu Jati)` — Barang Storable, Harga Pokok `$300.00`, Harga Daftar `$450.00` |
| **Kuantitas & Diskon** | `3` Unit dengan diskon volume `5%` (`$427.50/unit`, Subtotal `$1,282.50`, Margin `$382.50 / 29.82%`) |
| **Produk Opsional** | `Kursi Kantor Ergonomis` ditambahkan pada tab **Optional Products** |
| **Kasus Retur & Kredit** | Pelanggan kemudian mengembalikan `1` unit (`$427.50`) setelah lunas, diselesaikan dengan Nota Kredit parsial |

<a id="step-1-quotation"></a>
## Langkah 1: Menyusun Draf Penawaran (`S00021`)

1. Buka **Sales → Orders → Quotations** lalu klik **New**.
2. Pilih **Customer**: `PT Sumber Makmur Sejahtera`. Alamat penagihan, alamat kirim, tenaga penjual, dan tim penjualan otomatis terisi.
3. Pilih **Pricelist**: `Harga Grosir`.
4. Pada tab **Order Lines**, klik **Add a line**, pilih `Meja Kerja (Kayu Jati)`, isi **Quantity** `3`, periksa **Unit Price** `$450.00`, dan masukkan **Discount (%)** `5`.
   * Periksa total langsung di kanan bawah: **Untaxed / Total = `$1,282.50`** serta **Margin = `$382.50 (29.82%)`**.
5. Buka tab **Optional Products** lalu tambahkan `Kursi Kantor Ergonomis` sebagai penawaran tambahan.
6. Klik **Save**. ERPForAll menerbitkan nomor **`S00021`** berstatus **Quotation**.

![Draf Penawaran S00021 menampilkan daftar harga Harga Grosir, 3 unit diskon 5% ($1,282.50), margin langsung ($382.50 / 29.82%), dan tab Optional Products.](../../../assets/user-manual/sales/quotation-draft.webp)

<a id="step-2-confirm-order"></a>
## Langkah 2: Mengonfirmasi Penawaran Menjadi Pesanan Penjualan

1. Setelah pelanggan menyetujui penawaran, klik **Confirm** pada `S00021`.
2. Periksa hasil langsungnya:
   * Status dokumen berubah dari **Quotation** menjadi **Sales Order** (tetap bernomor `S00021`).
   * Pelanggan, perusahaan, dan daftar harga terkunci agar tidak berubah tidak sengaja.
   * ERPForAll otomatis membentuk dokumen pengiriman **`Main/OUT/00023`** (`Main/Stock → Customers`, Demand `3`) serta menampilkan tombol pintar **`1 Delivery`** dan tombol **`Create Invoice`**.

![Pesanan Penjualan S00021 terkonfirmasi dengan tombol pintar 1 Delivery dan tombol Create Invoice siap digunakan.](../../../assets/user-manual/sales/sales-order-confirmed.webp)

<a id="step-3-deliver-goods"></a>
## Langkah 3: Memvalidasi Pengiriman Gudang (`Main/OUT/00023`)

1. Klik **`1 Delivery`** pada `S00021` (atau buka **Inventory → Operations → Deliveries → `Main/OUT/00023`**).
2. Pastikan `3` unit `Meja Kerja (Kayu Jati)` sudah dicadangkan pada status **Ready** (`Main/Stock → Customers`).
3. Klik **Validate**.
   * Pengiriman `Main/OUT/00023` berpindah ke status **Done**.
   * Stok **On Hand** gudang berkurang **`3` unit**.
4. Kembali ke `S00021` melalui breadcrumb: baris pesanan kini menampilkan **Delivered Qty = `3`**.

![Delivery Order Main/OUT/00023 berstatus Done memastikan 3 unit telah dikirim ke pelanggan.](../../../assets/user-manual/sales/delivery-done.webp)

<a id="step-4-create-invoice"></a>
## Langkah 4: Menerbitkan Faktur Penjualan (`INV/2026/00026`)

1. Pada `S00021`, klik **Create Invoice**.
2. Pada wizard **Create Invoice**, tinjau opsi penagihan:
   * **Regular Invoice** (dipilih pada contoh ini — menagih seluruh `3` unit terkirim sebesar `$1,282.50`).
   * **Down Payment (percentage)** atau **Down Payment (fixed amount)** (berguna bila menagih uang muka sebelum pengiriman).
3. Klik **Create Draft Invoice**, tinjau baris dan total (`$1,282.50`), lalu klik **Confirm** untuk memposting **`INV/2026/00026`**.
   * Akuntansi mencatat **Debit Piutang Usaha `$1,282.50`** / **Kredit Pendapatan Penjualan `$1,282.50`**.

![Wizard Create Invoice pada S00021 menyediakan opsi Regular Invoice serta Down Payment persentase atau nominal tetap.](../../../assets/user-manual/sales/create-invoice-wizard.webp)

<a id="step-5-register-payment"></a>
## Langkah 5: Mencatat Pembayaran Pelanggan (`PBNK1/2026/00031`)

1. Pada faktur terposting **`INV/2026/00026`**, klik **Register Payment**.
2. Pilih `Main Bank` di **Journal**, pastikan **Amount** sebesar `$1,282.50`, lalu klik **Pay**.
3. Verifikasi faktur yang telah lunas:
   * Lencana status berubah menjadi **PAID** dengan **Amount Due = `$0.00`**.
   * Tombol pintar menautkan langsung ke **`1 Sales Orders`** (`S00021`) dan **`1 Payments`** (`PBNK1/2026/00031`).
   * Akuntansi mencatat **Debit Outstanding Receipts `$1,282.50`** / **Kredit Piutang Usaha `$1,282.50`**. Dana masuk ke `Main Bank` saat Anda [mencocokkan pembayaran dengan baris mutasi bank](accounting-bank-reconciliation.md).

![Faktur Pelanggan INV/2026/00026 lunas menampilkan status PAID, Amount Due $0.00, serta tombol pintar ke S00021 dan pembayaran PBNK1/2026/00031.](../../../assets/user-manual/sales/invoice-paid-linked-so.webp)

<a id="step-6-return-and-credit-note"></a>
## Langkah 6: Menangani Retur Pelanggan dan Nota Kredit Parsial

Misalkan pelanggan mengembalikan `1` meja (`$427.50`) setelah pengiriman dan pelunasan:

1. **Penerimaan Retur Fisik (`Main/IN/00025`)**:
   * Buka Delivery selesai `Main/OUT/00023` lalu klik **Return**.
   * ERPForAll membentuk draf penerimaan retur **`Main/IN/00025`** (`Customers → Main/Stock`).
   * Isi **Demand** pada baris perpindahan stok menjadi **`1`**, klik **Confirm**, lalu klik **Validate** untuk memasukkan kembali `1` unit ke `Main/Stock`.
2. **Nota Kredit Finansial (`RINV/2026/00004`)**:
   * Buka faktur terposting `INV/2026/00026` lalu klik **Credit Note**.
   * Pilih pengembalian sebagian, masukkan alasan retur, sesuaikan kuantitas Nota Kredit menjadi **`1`** unit (`$427.50`), lalu klik **Confirm** untuk memposting **`RINV/2026/00004`**.
   * Catat pembayaran pengembalian dana (atau simpan sebagai kredit untuk memotong faktur pelanggan berikutnya).

Status pesanan tetap **Fully Invoiced**. Jika penagihan mengikuti jumlah yang dipesan, retur fisik saja tidak menerbitkan nota kredit. Setelah nota kredit untuk unit yang dikembalikan diterbitkan, unit tersebut tidak ikut ditagih pada faktur berikutnya. Unit itu baru dapat ditagih kembali setelah barang pengganti dikirim.

<a id="full-cycle-audit-table"></a>
## Ringkasan Rantai Dokumen dan Dampak Stok/Keuangan

| Tahap | Referensi Dokumen | Modul | Perubahan Stok (`Main/Stock`) | Dampak Akuntansi |
| --- | --- | --- | --- | --- |
| 1. Penawaran | `S00021` (Draft) | Sales | `0` | Belum ada |
| 2. Konfirmasi SO | `S00021` (Sales Order) | Sales | `0` (`3` dicadangkan) | Belum ada |
| 3. Pengiriman | `Main/OUT/00023` (Done) | Inventory | **`-3` unit** | Persediaan / HPP keluar |
| 4. Faktur | `INV/2026/00026` (Posted) | Accounting | `0` | Dr Piutang `$1,282.50` / Cr Pendapatan `$1,282.50` |
| 5. Pembayaran | `PBNK1/2026/00031` (Paid) | Accounting | `0` | Dr Outstanding Receipts `$1,282.50` / Cr Piutang Usaha `$1,282.50` |
| 6a. Penerimaan Retur | `Main/IN/00025` (Done) | Inventory | **`+1` unit** | Pembalikan Persediaan / HPP |
| 6b. Nota Kredit Parsial | `RINV/2026/00004` (Posted) | Accounting | `0` | Dr Pendapatan `$427.50` / Cr Piutang `$427.50` |
| **Posisi Akhir Bersih** | — | **Semua** | **`-2` unit terjual** | **Pendapatan Bersih `$855.00`, kredit/retur `$427.50`** |

Periksa hasil komersial akhirnya di **Sales → Reporting → Sales Report** dan **Sales Pivot & Graph**, serta pastikan jurnalnya di **Accounting → More → Reporting → Profit and Loss** dan **Partner Ledger**.

![Sales Report memastikan omzet S00021 tercatat pada PT Sumber Makmur Sejahtera lengkap dengan drill-down dan ekspor.](../../../assets/user-manual/sales/sales-report.webp)
