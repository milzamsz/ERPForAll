---
schema: 1
id: user/inventory-traceability-and-routes
title: "Lot, Nomor Seri, Tanggal Kedaluwarsa, Rute Multi-Tahap, dan Landed Cost"
description: "Mengaktifkan pengaturan gudang lanjutan, melacak lot, nomor seri unik, dan kedaluwarsa, mengatur lokasi penyimpanan, putaway, rute, serta mengalokasikan Landed Cost ke valuasi stok."
audience: "functional"
kind: "task"
module: "stock"
version: "next"
lang: "id"
source_hash: "81d0cd289b080158c4f95bf43b81105ac08d5acc2736f690a42f85664390a4d4"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Lot, Nomor Seri, Tanggal Kedaluwarsa, Rute Multi-Tahap, dan Landed Cost

Operasi gudang tingkat lanjut membutuhkan pelacakan batch dan nomor seri, pemantauan masa kedaluwarsa, aturan putaway multi-lokasi, serta kapitalisasi biaya tambahan (landed cost) seperti ongkos kirim dan bea masuk ke dalam nilai persediaan.

<a id="enable-inventory-features"></a>
## Mengaktifkan Pelacakan, Lokasi, Paket, dan Rute

1. Buka **Inventory → More → Configuration → Settings** (membutuhkan izin Inventory Administrator / Settings Administration).
2. Aktifkan kapabilitas gudang yang dibutuhkan:
   * **Company-wide lot tracking** (Traceability): Membuka **Products → Lots/Serial Numbers** serta pengisian lot/seri pada transfer.
   * **Packages**: Membuka **Products → Packages** dan **Configuration → Package Types** untuk pengelolaan palet dan karton.
   * **Multiple locations**: Membuka **Configuration → Locations**, **Storage Categories**, dan **Putaway Rules**.
   * **Advanced routes**: Membuka **Configuration → Routes** dan **Rules** untuk alur penerimaan/pengiriman multi-tahap serta Make-to-Order (MTO).
3. Klik **Save** lalu muat ulang halaman agar menu konfigurasi baru tampil di bawah **Inventory → Products** dan **Inventory → More → Configuration**.

![Pengaturan Inventaris mengaktifkan Pelacakan Lot & Seri, Paket, Multi-Lokasi, Rute Lanjutan, dan kontrol Valuasi.](../../../assets/user-manual/inventory/inventory-settings.webp)

<a id="lots-serials-expiry"></a>
## Melacak Lot, Nomor Seri, dan Tanggal Kedaluwarsa

1. **Aktifkan Pelacakan pada Produk**: Buka produk storable → tab **Inventory** → atur **Traceability** ke **By Lots** (berdasarkan batch) atau **By Unique Serial Number** (satu unit per seri). Untuk barang kedaluwarsa, aktifkan **Expiration Date** dan isi masa simpan (misalnya `365` hari).
2. **Penerimaan dengan Lot & Kedaluwarsa**:
   * Buka dokumen penerimaan (**Inventory → Operations → Receipts**) lalu pindah ke tab **Detailed Operations**.
   * Isi atau pilih **Lot/Serial Number** (misalnya `LOT-UM-QA-01`), periksa **Expiration Date** yang otomatis terhitung, masukkan **Quantity** diterima, lalu klik **Validate**.
3. **Audit Daftar Lot**: Buka **Inventory → Products → Lots/Serial Numbers** untuk meninjau setiap lot/seri aktif, lokasi saat ini, jumlah on-hand, dan tanggal kedaluwarsa/peringatan. Pengiriman keluar otomatis mencadangkan stok mengikuti strategi FIFO/pengeluaran.

![Daftar Lots/Serial Numbers menampilkan setiap batch terlacak beserta produk, stok on-hand, dan tanggal kedaluwarsanya.](../../../assets/user-manual/inventory/lots-serials.webp)

![Tab Detailed Operations pada penerimaan yang divalidasi mencatat nomor Lot/Seri dan Tanggal Kedaluwarsa setiap baris barang.](../../../assets/user-manual/inventory/receipt-lot-expiry.webp)

<a id="locations-routes-putaway"></a>
## Lokasi, Kategori Penyimpanan, Aturan Putaway, dan Rute

Di bawah **Inventory → More → Configuration**:

* **Locations**: Definisikan zona fisik (seperti Area Penerimaan, Gudang Dingin, Lorong A, Area Packing) sebagai sub-lokasi di bawah lokasi stok gudang utama.
* **Storage Categories & Putaway Rules**: Batasi kapasitas berat atau paket per kategori penyimpanan serta arahkan otomatis barang masuk ke rak/lorong tujuan saat tiba.
* **Routes & Rules**: Atur aturan pull dan push antar lokasi (misalnya *Buy*, *Replenish on Order (MTO)*, atau multi-tahap *Input → Quality → Stock* dan *Pick → Pack → Ship*).

![Routes mendefinisikan bagaimana produk bergerak antara pemasok, zona gudang, dan pelanggan.](../../../assets/user-manual/inventory/routes-config.webp)

<a id="landed-costs"></a>
## Mengalokasikan Landed Cost ke Valuasi Persediaan

Ketika ongkos kirim masuk, asuransi, atau bea masuk harus dikapitalisasi ke harga pokok persediaan alih-alih langsung dibebankan:

1. Pastikan dokumen penerimaan stok telah berstatus **Done** dan Anda memiliki produk jasa yang ditandai sebagai layanan Landed Cost (misalnya *Inbound Freight & Customs*).
2. Buka **Inventory → Operations → Landed Costs** lalu klik **New**.
3. Lengkapi header (**Date**, **Account Journal**, dan **Transfers** memilih satu atau beberapa penerimaan tervalidasi).
4. Pada tab **Additional Costs**, tambahkan baris biaya berisi **Product**, **Description**, **Account**, **Split Method** (*Equal*, *By Quantity*, *By Current Cost*, *By Weight*, atau *By Volume*), dan nominal **Cost** (misalnya `$100.00`).
5. Klik **Compute** lalu buka tab **Valuation Adjustments** untuk memeriksa **Former Cost**, **Additional Landed Cost**, dan **New Cost** tiap produk (misalnya `$500.00 + $100.00 = $600.00`).
6. Klik **Validate**. Landed Cost berubah menjadi **Posted** dan memperbarui valuasi persediaan.

![Landed Cost berstatus Posted menampilkan rincian Former Cost, Additional Landed Cost, dan New Cost pada tab Valuation Adjustments.](../../../assets/user-manual/inventory/landed-cost-valuation.webp)

<a id="troubleshooting"></a>
## Mengatasi Kendala Pelacakan, Rute, dan Valuasi

* **Kolom Lot/Seri Tidak Muncul di Transfer**: Pastikan **Company-wide lot tracking** aktif pada **Inventory Settings** dan **Traceability** pada produk sudah diatur ke *By Lots* atau *By Unique Serial Number*.
* **Tab Valuation Adjustments Kosong pada Landed Cost**: Pastikan Transfer yang dipilih sudah berstatus **Done** dan memuat produk storable sebelum mengklik **Compute**.
* **Laporan Stock Valuation Membutuhkan Cost State Terpublikasi**: Jika **Reporting → Stock Valuation** melaporkan baris tanpa valuasi terpublikasi, pastikan biaya standar/rata-rata produk telah dipublikasikan sebelum membuka ulang laporan.
