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
source_hash: "31bec51b907a9ffcee2cdae9e2c3fd09b936ab0ab7424c8b60d3ae1ef35d9d9e"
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

* **Inventory User** memproses penerimaan, pengiriman dan scrap, memasukkan hasil hitung di Physical Inventory serta melihat laporan stok.
* **Inventory Administrator** memeriksa dan menerapkan hasil hitung, mencatat penghitungan langsung serta mengatur Inventory Settings, Operation Types, Locations, Routes, Rules, Putaway Rules, Storage Categories, Package Types, Quality Control Points dan Landed Costs.
* Untuk membuat draf RFQ lewat aturan pengisian ulang rute **Buy**, pasang addon **Purchase Stock** dan gunakan hak akses Purchase User. Proses otomatis setiap jam tidak memerlukan pengguna.

<a id="choose-transfer-and-track-lots"></a>
## Membuka Transfer dari Inventory Overview

1. Buka aplikasi **Inventory** untuk melihat dasbor **Overview** (tiap kartu operasi juga menyediakan tombol **Open Warehouse** untuk membuka pengaturan gudang langsung, dan administrator dapat mengelola gudang lewat **Inventory → Configuration → Warehouses**).
2. Klik **To Process** pada kartu tipe operasi (seperti **Receiving**, **Deliveries**, atau **Internal Transfers**—mengaktifkan **Multiple locations** otomatis mengaktifkan **Internal Moves**), atau buka **Inventory → Operations → Receipts / Deliveries / All Transfers**. Daftar transfer menampilkan strip KPI satu baris (**Ready**, **Waiting**, **Draft**, **Done**) berikon untuk penyaringan satu klik.
3. Buka transfer berstatus **Ready** lalu periksa:
   * Tab **Operations**: Daftar produk yang direncanakan, permintaan awal, dan satuan ukur.
   * Tab **Detailed Operations**: Baris perpindahan detail berisi lokasi asal/tujuan, nomor lot/seri, tanggal kedaluwarsa, dan jumlah selesai.
4. Untuk mengubah lokasi, kontak, tipe operasi atau tanggal, ubah bagian atas transfer lalu simpan. Baris produk yang masih terbuka mengikuti perubahan itu. Sistem melepas cadangan dari lokasi sumber lama, mencadangkannya di sumber baru dan mengirim ke tujuan baru. Baris produk yang sama dari beberapa rak digabung bila lokasinya menjadi sama. Jika barang sudah diambil dari sumber lama, hapus lebih dahulu barisnya di **Detailed Operations**.
5. Setelah memeriksa kuantitas, klik **Validate** agar transfer berstatus **Done** dan stok gudang diperbarui. Pada transfer selesai, klik **Return** lalu **Return All** untuk mengisi semua jumlah semula.

<a id="receive-less-than-planned"></a>
## Menerima Lebih Sedikit dari Rencana dan Backorder

1. Pada dokumen penerimaan berstatus **Ready**, buka tab **Detailed Operations** lalu isi jumlah fisik yang benar-benar diterima (misalnya `8` dari permintaan `10`).
2. Klik **Validate**.
3. Tergantung pengaturan **Create Backorder** pada tipe operasi:
   * **Ask**: Pilih **Create Backorder** untuk membuat penerimaan susulan bagi sisa `2` unit, atau **Close Remaining Demand** bila tidak ada kiriman lanjutan.
   * **Always**: Otomatis membuat dokumen backorder tanpa dialog konfirmasi. Retur tidak memiliki backorder. Tutup sisa permintaan lalu buat retur baru untuk mengembalikan sisanya nanti.
   * **Never**: Menutup penerimaan pada jumlah diterima tanpa backorder.

Di gudang dengan dua atau tiga tahap penerimaan atau pengiriman, transfer berikutnya dapat memakai jumlah yang sudah diselesaikan sebelumnya. Misalnya, setelah menerima atau mengambil `6` dari `10` unit, klik **Check Availability** pada transfer berikutnya, validasi `6` unit dan buat backorder untuk `4` unit. Sisa permintaan belum bisa ditutup selama barang masih dalam perjalanan. Selesaikan atau batalkan dahulu transfer yang membawanya. Membatalkan transfer itu juga menutup permintaan yang menunggunya.

<a id="physical-inventory-and-scrap"></a>
## Stok Opname (Physical Inventory) dan Pesanan Scrap

<a id="physical-stock-count"></a>
### Mencatat Penghitungan Stok Fisik
**Inventory User** memasukkan hasil hitung. Hanya **Inventory Administrator** yang bisa menerapkan koreksinya.

1. Inventory User membuka **Inventory → Operations → Physical Inventory**, memilih baris produk dan lokasi, memasukkan **Counted Quantity**, memeriksa **Difference** yang langsung diperbarui, lalu menyimpan. Untuk lokasi kosong, biarkan kuantitas nol dan centang **Counted**.
2. Inventory Administrator membuka daftar yang sama dengan filter **Counted**, memeriksa selisih lalu mengklik **Apply Count** pada baris tersebut. Jika barang bergerak setelah penghitungan, sistem menolak hasilnya. Klik **Clear Count** lalu hitung ulang.
3. Inventory Administrator juga dapat mencatat hasil hitung langsung melalui **Inventory → Operations → Record Stock Count**, misalnya untuk produk yang belum tercantum di lokasi itu.
   * Pilih **Location**, **Product**, **Lot/Serial Number** (bila dilacak), dan **Counted Quantity**.
   * Isi **Adjustment Note** (misalnya `Stok Opname Bulanan`) lalu terapkan hasil hitung.
   * Untuk kemasan atau konsinyasi, satu penghitungan berlaku bagi satu kemasan dan satu pemilik. Jika lokasi juga menyimpan produk tersebut dalam kemasan atau kepemilikan lain, penghitungan akan ditolak. Pilih kemasan dan pemilik yang Anda hitung atau centang **Count Only the Selected Package and Owner** jika Anda mengecualikan barang lainnya.
4. Periksa jumlah **On Hand**, **Reserved** dan **Available** per lokasi dan lot di **Physical Inventory**.

![Physical Inventory menampilkan jumlah On Hand, Reserved, dan Available secara langsung per produk, lokasi gudang, dan lot.](../../../assets/user-manual/inventory/physical-inventory.webp)

<a id="scrap-orders"></a>
### Mencatat Barang Rusak atau Kedaluwarsa (Scrap)
1. Buka **Inventory → Operations → Scrap** (lengkap dengan kartu filter ikon **Draft** dan **Done** di bagian atas) lalu klik **+ New**.
2. Pilih **Product** (ERPForAll otomatis mengisi **Unit** ukur bawaannya), masukkan **Quantity** yang dimusnahkan, serta pilih **Lot/Serial Number** (untuk produk terlacak) dan lokasi asal/scrap.
3. Klik **Validate** agar nomor referensi scrap (`SP/...`) diterbitkan dan kuantitas rusak dipindahkan keluar dari stok siap jual ke lokasi virtual Scrap.

<a id="manual-replenishment-buy"></a>
## Pengisian Ulang Stok dengan Aturan Pemesanan (Rute Buy)

1. Buka **Inventory → Operations → Replenishment** (atau **More → Configuration → Replenishment**).
2. Tinjau atau buat aturan dengan **Product**, **Location**, **Min Quantity** dan **Max Quantity**. Pastikan produk memiliki daftar harga pemasok aktif. Aturan tanpa rute memakai pembelian. **On Hand** dan **Forecast** mencakup rak dan tempat penyimpanan di bawah lokasi itu.
3. Klik **Request Quotation** atau **Order Once**. Sistem membuat draf RFQ sesuai **To Order** atau membuka penawaran aturan tersebut yang masih tertunda.
   * Jika proyeksi stok (stok saat ini + barang masuk − barang keluar) turun di bawah **Min Quantity**, **To Order** menunjukkan jumlah untuk mencapai **Max Quantity**, dibulatkan ke atas sesuai kelipatan **Multiple**.
   * Jika proyeksi sudah mencapai **Min Quantity**, sistem hanya memesan bila Anda mengisi **To Order Manual**. Jumlah ini berlaku sekali lalu dikosongkan.
   * **Forecast** melihat ke depan sesuai **Replenishment horizon (days)** di pengaturan persediaan. Jika pesanan terakhir aturan itu baru akan tiba setelah batas tersebut, tombol membuka pesanan itu tanpa membuat RFQ kedua. Isi **To Order Manual** untuk menambah pesanan.
4. Biarkan **Trigger** pada **Auto** agar sistem membuat draf setiap jam untuk aturan pembelian aktif dengan **Forecast** di bawah **Min Quantity**. Produk arsip, produk yang tidak bisa dibeli dan produk tanpa pelacakan stok dilewati. Jumlah manual saat stok sudah mencapai minimum menunggu klik tombol. Pembeli tetap meninjau dan mengonfirmasi setiap RFQ. Pilih **Manual** untuk memesan sendiri atau **Snooze 7 Days** untuk menjeda.
5. Jika proses per jam gagal memesan, misalnya karena tidak ada harga pemasok, lihat penyebabnya pada **Not Ordered**. Filter bernama sama menampilkan aturan yang bermasalah.

Tanpa addon **Purchase Stock** atau jika rutenya tidak membeli, **Order Once** membuat penerimaan mengikuti tahapan gudang. Proses per jam melewati aturan ini.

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
