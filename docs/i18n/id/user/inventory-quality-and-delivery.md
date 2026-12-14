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
source_hash: "5ffed078801ac77a21ae1e4676f36abe588aa1d9d830dfd6675cb4b0e20c975f"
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
   * **Operation Types** (misalnya *Receiving* atau *Deliveries*) tempat pemeriksaan otomatis muncul.
   * **Control Type**: *Pass - Fail*, *Instructions*, atau *Measure* (dengan rentang toleransi).
   * **Team** serta instruksi pemeriksaan.

<a id="quality-checks-and-alerts"></a>
## Menjalankan Quality Checks dan Quality Alerts

<a id="quality-checks"></a>
### Pemeriksaan Kualitas (Quality Checks)
1. Buka **Inventory → Operations → Quality Checks**. Strip dasbor di bagian atas menampilkan kartu ikon berkode warna untuk inspeksi **To Do**, **Passed**, dan **Failed**—klik kartu mana saja untuk menyaring seketika.
2. Buka satu pemeriksaan (misalnya `QC-2026-0003`) untuk melihat produk, referensi transfer, lot, dan instruksi pemeriksaan, lalu klik **Pass** atau **Fail** untuk mencatat hasil inspeksi.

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

<a id="warehouse-barcodes"></a>
## Menggunakan Barcode dan Nomenklatur GS1

* Tetapkan barcode unik pada setiap produk di **Products → General Information → Barcode**.
* Atur aturan penguraian barcode (termasuk pengenal aplikasi GS1 untuk GTIN, lot, dan tanggal kedaluwarsa) di **Settings → Reference Data → Barcode rules**.
* Untuk menampilkan barcode yang dapat dipindai pada slip transfer, faktur, atau dokumen cetak lainnya, lihat [Barcode pada Laporan Cetak](report-barcodes.md).

<a id="troubleshooting"></a>
## Mengatasi Kendala Kualitas & Pengiriman

* **Quality Check Tidak Muncul Saat Penerimaan**: Pastikan **Quality Control Point** aktif dan cocok dengan produk/kategori serta **Operation Type** (misalnya *Receiving*) pada transfer terkait.
* **Mencatat Cacat Setelah Pemeriksaan Gagal**: Bila suatu pemeriksaan ditandai **Fail**, buat **Quality Alert** terkait di **Inventory → Operations → Quality Alerts** untuk menugaskan investigasi akar masalah dan tindak lanjut korektif ke tim QA.
