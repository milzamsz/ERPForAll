---
schema: 1
id: user/inventory-full-cycle-example
title: "Contoh Full Cycle Inventaris: Penerimaan hingga Pengiriman dengan Lot, QC, Landed Cost, dan Opname"
description: "Ikuti satu produk terlacak lot dari pengaturan gudang dan penerimaan dengan tanggal kedaluwarsa, kapitalisasi Landed Cost, penanganan Quality Alert, stok opname, scrap, hingga audit lengkap di Moves History."
audience: "functional"
kind: "tutorial"
module: "stock"
version: "next"
lang: "id"
source_hash: "27136303a3be531fe6647e984c2fa35122c266d161e42357cbb7277629bd91e6"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Contoh Full Cycle Inventaris: Penerimaan hingga Pengiriman dengan Lot, QC, Landed Cost, dan Opname

Studi kasus ini menelusuri satu produk terlacak lot melalui seluruh operasi gudang utama di ERPForAll: mengaktifkan pelacakan di Pengaturan Inventaris, menerima barang dengan nomor Lot dan Tanggal Kedaluwarsa, mengapitalisasi ongkos angkut lewat Landed Cost, mencatat dan menutup Quality Alert, melakukan stok opname fisik, memusnahkan barang rusak (scrap), serta mengaudit seluruh riwayat di **Moves History**.

<a id="scenario-overview"></a>
## Skenario Bisnis dan Data Awal

| Parameter | Nilai Studi Kasus |
| --- | --- |
| **Produk** | Produk Storable terlacak Lot (`Tracking: By Lots`, `Expiration Date: ON`, masa simpan `365` hari, Harga Pokok `$50.00`) |
| **Penerimaan Masuk** | `Main/IN/00028` — `10` unit pada Lot **`LOT-UM-QA-01`** (Kedaluwarsa `11/26/2027`) |
| **Landed Cost** | `LC/00001` — `Inbound Freight & Customs`, `$100.00` dibagi `By Quantity` (`$500.00 → $600.00`, `$60.00/unit`) |
| **Kontrol Kualitas** | Quality Alert **`QA/00001`** (`Main Quality Team`) diproses dari `Confirmed` → `Solved` |
| **Stok Opname** | `Record Stock Count` memperbarui `LOT-UM-QA-01` dari `10` → `12` unit (ditemukan surplus `+2`) |
| **Scrap** | `1` unit rusak di-scrap dari `LOT-UM-QA-01` → sisa **`11` unit On Hand** |

<a id="step-1-enable-tracking"></a>
## Langkah 1: Mengaktifkan Pengaturan Pelacakan dan Mengatur Produk

1. Buka **Inventory → More → Configuration → Settings** dan pastikan **Company-wide lot tracking**, **Packages**, **Multiple locations**, serta **Advanced routes** aktif, lalu klik **Save** dan muat ulang halaman.
2. Buka **Inventory → Products → Products → New**:
   * Atur **Product Type** ke Barang Storable dan **Cost** sebesar `$50.00`.
   * Pada tab **Inventory**, pilih **Traceability** = **`By Lots`**, aktifkan **Expiration Date**, dan isi **Expiration Time**: `365` hari.
   * Klik **Save**.

![Pengaturan Inventaris dengan Pelacakan Lot & Seri, Paket, Multi-Lokasi, dan Rute Lanjutan dalam keadaan aktif.](../../../assets/user-manual/inventory/inventory-settings.webp)

<a id="step-2-receive-lot-expiry"></a>
## Langkah 2: Menerima Stok dengan Nomor Lot dan Tanggal Kedaluwarsa (`Main/IN/00028`)

1. Buka **Inventory → Operations → Receipts** lalu klik **New**.
2. Pilih **Operation Type**: `Receiving` (`Vendors → Main/Stock`), tambahkan produk terlacak lot sebanyak `10` unit, lalu simpan.
3. Buka tab **Detailed Operations**, isi **Lot/Serial Number**: **`LOT-UM-QA-01`**, periksa **Expiration Date** yang otomatis terisi (`11/26/2027`), masukkan **Quantity / Done**: `10`, lalu klik **Validate**.
4. Pastikan **`Main/IN/00028`** berpindah ke **Done**, dan verifikasi **`LOT-UM-QA-01`** muncul di **Inventory → Products → Lots/Serial Numbers** dengan `10` unit on hand.

![Tab Detailed Operations pada Main/IN/00028 mencatat Lot LOT-UM-QA-01 beserta Tanggal Kedaluwarsanya.](../../../assets/user-manual/inventory/receipt-lot-expiry.webp)

![Penerimaan Main/IN/00028 berstatus Done memastikan 10 unit terlacak lot telah masuk ke Main/Stock.](../../../assets/user-manual/inventory/receipt-done-lot.webp)

<a id="step-3-landed-cost"></a>
## Langkah 3: Mengapitalisasi Ongkos Angkut dengan Landed Cost (`LC/00001`)

Alokasikan `$100.00` biaya angkut masuk ke penerimaan **`Main/IN/00028`** agar valuasi persediaan mencerminkan harga perolehan sebenarnya:

1. Buka **Inventory → Operations → Landed Costs** lalu klik **New**.
2. Pilih **Transfers**: `Main/IN/00028`.
3. Pada tab **Additional Costs**, tambahkan produk jasa **`Inbound Freight & Customs`**, **Split Method**: `By Quantity`, **Cost**: `$100.00`.
4. Klik **Compute** lalu tinjau tab **Valuation Adjustments**:
   * **Former Cost**: `$500.00` (`10 × $50.00`)
   * **Additional Landed Cost**: `$100.00`
   * **New Cost**: **`$600.00`** (`$60.00/unit`)
5. Klik **Validate**. Status **`LC/00001`** berubah menjadi **Posted**.

![Landed Cost LC/00001 berstatus Posted menampilkan Former Cost $500.00 + Additional Landed Cost $100.00 = New Cost $600.00.](../../../assets/user-manual/inventory/landed-cost-valuation.webp)

<a id="step-4-quality-alert"></a>
## Langkah 4: Mencatat dan Menyelesaikan Quality Alert (`QA/00001`)

Bila pemeriksaan penerimaan menemukan kardus lembap pada sebagian lot:

1. Buka **Inventory → Operations → Quality Alerts** lalu klik **New**.
2. Tautkan produk terdampak, **Lot/Serial**: `LOT-UM-QA-01`, dan **Quality Team**: `Main Quality Team`, lalu klik **Confirm** (`QA/00001`).
3. Setelah pengemasan ulang dan verifikasi unit baik selesai, klik **Mark Solved** agar peringatan ditutup pada status **Solved** dengan jejak audit kualitas lengkap.

![Quality Alert QA/00001 melacak inspeksi kemasan bersama Main Quality Team hingga penyelesaian.](../../../assets/user-manual/inventory/quality-alert.webp)

<a id="step-5-cycle-count-and-scrap"></a>
## Langkah 5: Melakukan Stok Opname (`10 → 12`) dan Scrap Barang Rusak (`12 → 11`)

1. **Stok Opname Fisik (`Record Stock Count`)**:
   * Sebagai **Inventory Administrator**, buka **Inventory → Operations → Record Stock Count**.
   * Pilih **Location**: `Main/Stock`, produk terkait, **Lot/Serial**: `LOT-UM-QA-01`, masukkan **Counted Quantity**: `12` (misalnya ditemukan 2 unit berlebih saat penataan rak), isi **Adjustment Note**, lalu terapkan.
   * Buka **Inventory → Operations → Physical Inventory** untuk memverifikasi **On Hand = `12`** pada `LOT-UM-QA-01`.
2. **Scrap Unit Rusak**:
   * Buka **Inventory → Operations → Scrap** lalu klik **New**.
   * Pilih produk, pastikan **Unit**: `Units`, pilih **Lot/Serial**: `LOT-UM-QA-01`, masukkan **Quantity**: `1`, lalu klik **Validate**.
   * Pesanan Scrap menjadi **Done** (`Main/Stock → Virtual Locations/Scrap`), menyisakan **`11` unit siap jual On Hand**.

![Physical Inventory memastikan stok On Hand terbarui menjadi 12 unit untuk LOT-UM-QA-01 setelah Record Stock Count.](../../../assets/user-manual/inventory/physical-inventory.webp)

![Pesanan Scrap berstatus Done mengeluarkan 1 unit rusak dari LOT-UM-QA-01 keluar dari stok siap jual.](../../../assets/user-manual/inventory/scrap-done.webp)

<a id="step-6-audit-moves-history"></a>
## Langkah 6: Mengaudit Seluruh Pergerakan di Moves History dan Rekonsiliasi Stok

Buka **Inventory → More → Reporting → Moves History** lalu saring berdasarkan produk atau lot `LOT-UM-QA-01`. Setiap kejadian gudang tercatat kronologis dan cocok persis dengan saldo akhir:

| Tahap | Operasi / Dokumen | Lokasi Asal → Tujuan | Perubahan Qty | Saldo On Hand | Valuasi per Unit |
| --- | --- | --- | --- | ---: | ---: |
| 1. Penerimaan Masuk | `Main/IN/00028` (`LOT-UM-QA-01`) | `Vendors → Main/Stock` | `+10` | `10` | `$50.00` (`$500.00`) |
| 2. Landed Cost | `LC/00001` (Posted) | Penyesuaian Valuasi | `0` | `10` | **`$60.00` (`$600.00`)** |
| 3. Quality Alert | `QA/00001` (`Solved`) | Catatan Inspeksi | `0` | `10` | `$60.00` |
| 4. Stok Opname | `Record Stock Count` | `Inventory Adj. → Main/Stock` | `+2` | `12` | `$60.00` |
| 5. Scrap | Scrap (`Done`) | `Main/Stock → Scrap` | `-1` | **`11`** | `$60.00` |
| 6. Pengiriman / Pengisian ulang | Keluar `Main/OUT/...` (FIFO) | `Main/Stock → Customers` | `-qty` | `11 − qty` | Aturan pengisian ulang membuat draf RFQ di bawah Min Qty |

![Moves History menampilkan setiap penerimaan, penyesuaian stok opname, scrap, dan pengiriman yang tervalidasi lengkap dengan jejak lot.](../../../assets/user-manual/inventory/moves-history.webp)
