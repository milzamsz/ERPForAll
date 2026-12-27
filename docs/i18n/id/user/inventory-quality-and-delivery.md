---
schema: 1
id: user/inventory-quality-and-delivery
title: "Kontrol Kualitas, Armada Kendaraan, Kurir Pengiriman, dan Barcode"
description: "Mengatur Quality Control Points dan Tim Kualitas, mengelola Quality Checks dan Quality Alerts, memelihara Armada Kendaraan dan opsi pengiriman, serta memakai barcode di gudang."
audience: "functional"
kind: "task"
module: "quality_control"
version: "next"
lang: "id"
source_hash: "2cffae52e341939692679ba4265e12e7142b7051c7125108b52235ecf049ce79"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Kontrol Kualitas, Armada Kendaraan, Kurir Pengiriman, dan Barcode

ERPForAll mengintegrasikan **Kontrol Kualitas (Quality Control)**, manajemen **Armada Kendaraan (Fleet)**, **Kurir Pengiriman**, dan nomenklatur **Barcode** langsung di dalam **Inventory** sehingga inspeksi, pengiriman, dan pemindaian terhubung erat dengan operasi gudang.

<a id="quality-control-setup"></a>
## Mengatur Tim Kualitas dan Quality Control Points

1. **Quality Teams** (**Inventory → More → Configuration → Quality Teams**): Buat tim penanggung jawab QA (misalnya *Main Quality Team*) yang menangani inspeksi dan peringatan kualitas.
2. **Quality Control Points (QCP)** (**Inventory → More → Configuration → Quality Control Points**): Tentukan pemicu inspeksi otomatis dengan memilih:
   * **Products** atau **Product Categories** yang diperiksa.
   * Pilih **Operation Type** yang memicu pemeriksaan otomatis, misalnya *Receiving* atau *Deliveries*. Kosongkan untuk memeriksa semua jenis transfer.
   * **Control Type**: *Pass - Fail*, *Instructions*, atau *Measure* (dengan rentang toleransi).
   * **Team** serta instruksi pemeriksaan.

Sistem membuat pemeriksaan saat transfer dikonfirmasi. Backorder memiliki pemeriksaan sendiri untuk barang yang tiba kemudian. Jika Anda menambahkan titik kontrol ketika transfer sudah terbuka, klik **Validate** untuk membuat dan membuka pemeriksaan yang belum ada. Catat hasilnya lalu validasi ulang transfer.

Penjualan dan pengembalian di kasir, posting produksi serta paket produk membuat dan menyelesaikan transfer stok dalam satu langkah. Titik kontrol transfer tidak berlaku karena tidak ada jeda untuk pemeriksaan. Produksi memiliki pemeriksaan sendiri.

<a id="quality-checks-and-alerts"></a>
## Menjalankan Quality Checks dan Quality Alerts

<a id="quality-checks"></a>
### Pemeriksaan Kualitas (Quality Checks)
1. Buka **Inventory → Operations → Quality Checks**. Strip dasbor di bagian atas menampilkan kartu ikon berkode warna untuk inspeksi **To Do**, **Passed**, dan **Failed**—klik kartu mana saja untuk menyaring seketika.
2. Buka satu pemeriksaan (misalnya `QC-2026-0003`) untuk melihat produk, referensi transfer, lot, dan instruksi pemeriksaan, lalu klik **Pass** atau **Fail** untuk mencatat hasil inspeksi.
3. Untuk pemeriksaan *Measure*, masukkan hasil ukur lalu klik **Check Measurement**. Nilai toleransi menentukan hasil sehingga tombol **Pass** tidak tersedia. Hanya manajer persediaan yang boleh mengubah jenis atau toleransi dari titik kontrol.

![Daftar Quality Checks menampilkan seluruh inspeksi gudang terjadwal maupun selesai beserta produk, tim, dan statusnya.](../../../assets/user-manual/inventory/quality-checks.webp)

<a id="quality-alerts"></a>
### Peringatan Kualitas (Quality Alerts)
Saat ditemukan cacat barang, ketidaksesuaian pemasok, atau kerusakan kemasan:

1. Buka **Inventory → Operations → Quality Alerts** lalu klik **New**.
2. Isi judul yang jelas, pilih **Product** terdampak, **Lot/Serial** (opsional), **Quality Team**, **Priority**, serta catatan akar masalah dan tindakan perbaikan.
3. Jalankan siklus statusnya: **New** → **Confirmed** → **Mark Solved** (**Solved**) setelah tindakan korektif terverifikasi.

![Quality Alert melacak temuan cacat produk, tim QA penanggung jawab, prioritas, hingga tahap penyelesaian Solved.](../../../assets/user-manual/inventory/quality-alert.webp)

<a id="fleet-and-delivery"></a>
## Mengelola Armada Kendaraan dan Kurir Pengiriman

* **Vehicle Categories & Fleet Vehicles** (**Inventory → More → Configuration → Vehicle Categories** dan **Fleet Vehicles**): Kelola kendaraan pengiriman internal (misalnya *Delivery Van 01*), nomor polisi, pengemudi, kapasitas, dan kategori kendaraan untuk penjadwalan pengiriman.
* **Delivery Carriers & Pengaturan Pengiriman** (**Inventory → More → Configuration → Settings**): Aktifkan opsi pengiriman/kurir untuk menautkan metode pengiriman dan perhitungan ongkos kirim pada pesanan penjualan serta pengiriman keluar.
  * Masukkan tarif dan batas pengiriman dalam mata uang perusahaan. Sistem mengonversi biaya untuk pesanan dalam mata uang lain.
  * **Add Shipping** mempertahankan satu baris ongkos kirim per penawaran. Pilih **Delivery Method** lain lalu klik lagi untuk mengganti biaya lama.
  * Pengiriman pesanan terkonfirmasi dan setiap backorder memakai metode pengiriman dari pesanan tersebut.
  * Setelah pengiriman selesai, klik **Dispatch to Carrier** dan isi nomor pelacakan dari kurir. Klik lagi untuk mengoreksi nomor.

<a id="warehouse-barcodes"></a>
## Menggunakan Barcode dan Nomenklatur GS1

* Tetapkan barcode unik pada setiap produk di **Products → General Information → Barcode**.
* Atur aturan penguraian barcode (termasuk pengenal aplikasi GS1 untuk GTIN, lot, dan tanggal kedaluwarsa) di **Settings → Reference Data → Barcode rules**.
* Label karton mengenali produk baik nomor di kartu produknya terdiri dari 8, 12, 13 maupun 14 digit. Pemindaian kode kemasan seperti karton berisi 12 buah menghitung jumlah satuan di dalamnya.
* Pada penerimaan barang, pemindaian lot menyimpan tanggal kedaluwarsa yang tertera pada label.
* **Cancel** pada sesi pemindaian menghapus kuantitas yang dipindai dalam sesi tersebut dari transfer. Kuantitas dari sesi lain tetap tersimpan. Untuk sesi sebelum versi ini, periksa **Detailed Operations** setelah pembatalan karena jumlahnya tidak otomatis dihapus.
* Untuk menampilkan barcode yang dapat dipindai pada slip transfer, faktur, atau dokumen cetak lainnya, lihat [Barcode pada Laporan Cetak](report-barcodes.md).

<a id="troubleshooting"></a>
## Mengatasi Kendala Kualitas & Pengiriman

* **Pemeriksaan kualitas tidak muncul saat penerimaan**. Pastikan **Quality Control Point** aktif dan cocok dengan produk atau kategori serta **Operation Type** yang tepat pada transfer, misalnya *Receiving*. Jika transfer sudah dikonfirmasi sebelum titik kontrol dibuat, klik **Validate** sekali untuk membuat pemeriksaan.
* **Mencatat Cacat Setelah Pemeriksaan Gagal**: Bila suatu pemeriksaan ditandai **Fail**, buat **Quality Alert** terkait di **Inventory → Operations → Quality Alerts** untuk menugaskan investigasi akar masalah dan tindak lanjut korektif ke tim QA.
