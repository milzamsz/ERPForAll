---
schema: 1
id: user/manage-warehouse
title: "Operasi Gudang, Stok Opname, Scrap, dan Pengisian Ulang"
description: "Menavigasi Inventory Overview, memproses penerimaan, pengiriman, dan backorder, melakukan stok opname dan scrap, menjalankan aturan replenishment, serta mengaudit laporan stok."
audience: "functional"
kind: "task"
module: "stock"
version: "next"
lang: "id"
source_hash: "12cf4968d7bcb54482c1b8ff2dd29cf630514d5b8eaa4ceb73f947022b569f77"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Operasi Gudang, Stok Opname, Scrap, dan Pengisian Ulang

Aplikasi **Inventory** memberi operator gudang visibilitas real-time terhadap penerimaan barang masuk, pengiriman pelanggan, stok opname, pemusnahan barang rusak (scrap), serta pengisian ulang stok otomatis.

![Inventory Overview mengelompokkan antrean kerja gudang berdasarkan tipe operasi—Receiving, Deliveries, dan operasi kustom—dengan penghitung To Process, Waiting, Late, dan Backorders.](../../../assets/user-manual/inventory/overview-dashboard.webp)

<a id="before-starting"></a>
## Prasyarat dan Peran

* **Inventory User**: Memproses penerimaan, pengiriman, stok opname, pesanan scrap, serta membaca laporan stok.
* **Inventory Administrator**: Mengatur Pengaturan Inventaris, Operation Types, Lokasi, Rute, Aturan, Putaway Rules, Storage Categories, Package Types, Quality Control Points, dan Landed Costs.
* **Replenishment (Rute Buy)**: Membuat draf RFQ dari aturan pengisian ulang memerlukan modul **Purchase Stock** dan izin Purchase User.

<a id="choose-transfer-and-track-lots"></a>
## Membuka Transfer dari Inventory Overview

1. Buka aplikasi **Inventory** untuk melihat dasbor **Overview** (tiap kartu operasi juga menyediakan tombol **Open Warehouse** untuk membuka pengaturan gudang langsung, dan administrator dapat mengelola gudang lewat **Inventory → Configuration → Warehouses**).
2. Klik **To Process** pada kartu tipe operasi (seperti **Receiving**, **Deliveries**, atau **Internal Transfers**—mengaktifkan **Multiple locations** otomatis mengaktifkan **Internal Moves**), atau buka **Inventory → Operations → Receipts / Deliveries / All Transfers**. Daftar transfer menampilkan strip KPI satu baris (**Ready**, **Waiting**, **Draft**, **Done**) berikon untuk penyaringan satu klik.
3. Buka transfer berstatus **Ready** lalu periksa:
   * Tab **Operations**: Daftar produk yang direncanakan, permintaan awal, dan satuan ukur.
   * Tab **Detailed Operations**: Baris perpindahan detail berisi lokasi asal/tujuan, nomor lot/seri, tanggal kedaluwarsa, dan jumlah selesai.
4. Klik **Validate** setelah jumlah diverifikasi agar status berubah menjadi **Done** dan stok on-hand gudang langsung terbarui. Pada transfer selesai, klik **Return** menyediakan tombol satu klik **Return All** untuk mengisi seluruh kuantitas awal sekaligus.

<a id="receive-less-than-planned"></a>
## Menerima Lebih Sedikit dari Rencana dan Backorder

1. Pada dokumen penerimaan berstatus **Ready**, buka tab **Detailed Operations** lalu isi jumlah fisik yang benar-benar diterima (misalnya `8` dari permintaan `10`).
2. Klik **Validate**.
3. Tergantung pengaturan **Create Backorder** pada tipe operasi:
   * **Ask**: Pilih **Create Backorder** untuk membuat penerimaan susulan bagi sisa `2` unit, atau **Close Remaining Demand** bila tidak ada kiriman lanjutan.
   * **Always**: Otomatis membuat dokumen backorder tanpa dialog konfirmasi.
   * **Never**: Menutup penerimaan pada jumlah diterima tanpa backorder.

<a id="physical-inventory-and-scrap"></a>
## Stok Opname (Physical Inventory) dan Pesanan Scrap

<a id="physical-stock-count"></a>
### Mencatat Penghitungan Stok Fisik
1. Buka **Inventory → Operations → Record Stock Count** (wizard stok opname terpandu) untuk menyesuaikan jumlah stok:
   * Pilih **Location**, **Product**, **Lot/Serial Number** (bila dilacak), dan **Counted Quantity**.
   * Isi **Adjustment Note** (misalnya `Stok Opname Bulanan`) lalu terapkan hasil hitung.
2. Sebagai alternatif, buka **Inventory → Operations → Physical Inventory**, buka satu baris quant, masukkan **Counted Quantity** (**Difference** langsung terhitung otomatis), lalu klik **Apply Count**. Verifikasi saldo **On Hand**, **Reserved**, dan **Available** terbaru per lokasi dan lot.

![Physical Inventory menampilkan jumlah On Hand, Reserved, dan Available secara langsung per produk, lokasi gudang, dan lot.](../../../assets/user-manual/inventory/physical-inventory.webp)

<a id="scrap-orders"></a>
### Mencatat Barang Rusak atau Kedaluwarsa (Scrap)
1. Buka **Inventory → Operations → Scrap** (lengkap dengan kartu filter ikon **Draft** dan **Done** di bagian atas) lalu klik **+ New**.
2. Pilih **Product** (ERPForAll otomatis mengisi **Unit** ukur bawaannya), masukkan **Quantity** yang dimusnahkan, serta pilih **Lot/Serial Number** (untuk produk terlacak) dan lokasi asal/scrap.
3. Klik **Validate** agar nomor referensi scrap (`SP/...`) diterbitkan dan kuantitas rusak dipindahkan keluar dari stok siap jual ke lokasi virtual Scrap.

<a id="manual-replenishment-buy"></a>
## Pengisian Ulang Stok dengan Aturan Pemesanan (Rute Buy)

1. Buka **Inventory → Operations → Replenishment** (atau **More → Configuration → Replenishment**).
2. Tinjau atau buat aturan pengisian ulang berisi **Product**, **Location**, **Min Quantity**, **Max Quantity**, dan rute **Buy** (pastikan produk memiliki Vendor Pricelist aktif).
3. Klik **Request Quotation** (atau biarkan jadwal replenishment mengevaluasi stok proyeksi):
   * Saat stok proyeksi (on-hand + masuk − keluar) turun di bawah **Min Quantity**, ERPForAll menyusun draf RFQ untuk menutup selisih hingga **Max Quantity**.
   * Jika stok proyeksi sudah berada pada atau di atas **Min Quantity**, sistem tidak membuat RFQ duplikat kecuali Anda memasukkan kuantitas manual.

<a id="verify-stock-records"></a>
## Mengaudit Posisi Stok dan Riwayat Pergerakan

Buka **Inventory → More → Reporting** untuk mengaudit saldo serta riwayat pergerakan gudang:

* **Stock**: Daftar quant read-only berisi **On Hand**, **Reserved**, dan **Available** per lokasi dan lot.
* **Stock Report / Product Stock Position**: Tampilan stok hierarkis berdasarkan zona gudang dan produk.
* **Moves History**: Log audit lengkap setiap baris pergerakan stok lengkap dengan tanggal, referensi, produk, lot/seri, lokasi asal/tujuan, kuantitas, dan status.
* **Moves Analysis & Returns**: Analitik pivot/grafik operasional dan pelacakan khusus transaksi retur.

![Moves History mencatat setiap penerimaan, pengiriman, stok opname, dan scrap yang divalidasi dengan jejak lokasi dan lot penuh.](../../../assets/user-manual/inventory/moves-history.webp)

<a id="failure-and-recovery"></a>
## Mengatasi Kendala Operasi Gudang

* **Penolakan Stok Negatif Saat Validasi**: Jika lokasi penyimpanan melarang stok negatif dan stok bebas tidak mencukupi, ERPForAll menghentikan **Validate** tanpa memindahkan barang. Sesuaikan kuantitas dengan stok tersedia atau validasi penerimaan masuk terlebih dahulu.
* **Transfer Internal Belum Tampil**: Aktifkan **Multiple locations** pada **Inventory → Configuration → Settings** lalu simpan; ERPForAll otomatis mengaktifkan tipe operasi **Internal Moves** pada gudang Anda.
* **Guard Cost State pada Valuasi Stok**: Jika **Reporting → Stock Valuation** melaporkan suatu pergerakan belum memiliki published valuation, terbitkan cost state produknya terlebih dahulu sebelum membaca total nilai stok.

Untuk studi kasus menyeluruh mencakup penerimaan lot, kedaluwarsa, valuasi Landed Cost, Quality Alert, stok opname, scrap, dan rekonsiliasi Moves History, lihat [Contoh Full Cycle Inventaris: Penerimaan hingga Pengiriman dengan Lot, QC, Landed Cost, dan Opname](inventory-full-cycle-example.md).
