---
schema: 1
id: user/sales-pricing-and-analytics
title: "Daftar Harga, Diskon, Tim Penjualan, Margin, dan Analitik Penjualan"
description: "Mengatur daftar harga multi-mata uang, program diskon & loyalitas, template penawaran, dan tim penjualan, serta menganalisis pendapatan dan margin lewat Laporan Penjualan, Pivot, dan Grafik."
audience: "functional"
kind: "task"
module: "sale"
version: "next"
lang: "id"
source_hash: "c6b5f63d2e9a1e09c70edd0e2b0bdbe634f6e1067844f07a0277e76cdd2a1442"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Daftar Harga, Diskon, Tim Penjualan, Margin, dan Analitik Penjualan

Tim komersial menggunakan **Pricelists**, **Discounts & Loyalty**, **Quotation Templates**, **Sales Teams**, dan **Sales Reporting** untuk menstandardisasi harga lintas segmen pelanggan, menjaga margin kotor, serta memantau kinerja penjualan.

<a id="pricelists"></a>
## Mengatur Daftar Harga Multi-Mata Uang (Pricelists)

1. Buka **Sales → Products → Pricelists** untuk meninjau tingkatan harga pelanggan yang tersedia (misalnya *Harga Grosir*, *Harga Pelanggan VIP*, *Reseller*, dan *Harga Rupiah*).
2. Klik **New** (atau buka daftar harga yang ada) untuk mengatur:
   * **Currency**: Menjual dalam mata uang lokal atau asing (menggunakan kurs dari **Settings → Reference Data → Currencies**).
   * **Price Rules**: Tambahkan aturan per produk, varian, atau kategori lengkap dengan **Minimum Quantity**, **Validity Dates**, dan rumus harga (**Fixed Price**, **Percentage Discount**, atau **Formula** berbasis harga jual maupun biaya + markup).
3. Tetapkan daftar harga bawaan pada kartu kontak pelanggan atau pilih langsung saat menyusun penawaran.

![Daftar Harga mengelola tingkatan harga grosir, VIP, reseller, dan mata uang asing secara otomatis pada penawaran.](../../../assets/user-manual/sales/pricelists.webp)

<a id="discounts-templates-teams"></a>
## Diskon & Loyalitas, Template Penawaran, dan Tim Penjualan

* **Discounts & Loyalty** (**Sales → Products → Discounts & Loyalty**): Mendefinisikan promo diskon, kode kupon, dan program loyalitas yang dapat diterapkan tenaga penjual pada penawaran.
* **Quotation Templates** (**Sales → Configuration → Quotation Templates**): Menyusun paket produk standar, layanan berkala, masa berlaku, dan produk opsional (misalnya *Office Starter Pack* atau *Managed IT Support*) agar penawaran tersusun cepat dan seragam.
* **Sales Teams** (**Sales → Configuration → Sales Teams**): Mengelompokkan tenaga penjual berdasarkan wilayah, kanal, atau segmen beserta pimpinan tim dan target penagihan bulanan.
* **Sales Settings** (**Sales → Configuration → Settings**): Mengaktifkan diskon, daftar harga, perhitungan margin, template penawaran, penguncian pesanan terkonfirmasi, serta kebijakan penagihan bawaan (berdasarkan dipesan vs terkirim).

<a id="sales-reporting"></a>
## Menganalisis Pendapatan dan Margin lewat Laporan Penjualan

Buka **Sales → Reporting** untuk meninjau kinerja komersial dari tiga sudut pandang:

1. **Sales Report**: Laporan hierarkis dinamis yang merangkum penjualan terkonfirmasi per pelanggan dan pesanan lengkap dengan filter periode, perbandingan, drill-down ke pesanan, serta ekspor PDF/XLSX. Pesanan bermata uang asing dikonversi menggunakan kurs tersimpan per pesanan dan dibulatkan per pesanan dalam mata uang perusahaan agar baris rincian, subtotal pelanggan, dan total keseluruhan selalu tepat cocok.
2. **Sales by Product**: Memecah penjualan terkonfirmasi dan penawaran terbuka per produk—lengkap dengan **Qty**, **Untaxed**, **Margin**, dan **`Margin %`** yang selaras langsung dengan **Sales Report**—agar tim operasional dan komersial memantau produk terlaris, profitabilitas, serta pipeline permintaan.
3. **Sales Pivot & Graph (`Sales Analysis`)**: Tampilan **List**, **Pivot**, dan **Graph** (Grafik Batang dengan label sumbu-X miring yang rapi, Garis, dan Lingkaran) interaktif untuk membedah omzet, kuantitas, dan margin per tenaga penjual, tim, pelanggan, produk, atau bulan.

![Sales Report merangkum total penjualan per pelanggan lengkap dengan filter periode, drill-down pesanan, dan opsi ekspor.](../../../assets/user-manual/sales/sales-report.webp)

![Sales by Product menampilkan kuantitas, pendapatan sebelum pajak, margin kotor, dan Margin % per produk untuk Confirmed Sales dan Open Quotations.](../../../assets/user-manual/sales/sales-by-product-margin.webp)

![Sales Pivot & Graph memungkinkan pimpinan komersial menyilang-tabelkan omzet, kuantitas, dan margin berdasarkan produk, tim, dan periode.](../../../assets/user-manual/sales/sales-pivot.webp)

<a id="troubleshooting"></a>
## Mengatasi Kendala Harga dan Laporan Penjualan

* **Aturan Daftar Harga Tidak Berlaku pada Penawaran**: Periksa **Minimum Quantity**, **Start/End Date**, dan **Currency** pada aturan daftar harga, serta pastikan produk atau kategori baris sesuai.
* **Label Sumbu-X Padat pada Grafik Batang**: Saat menampilkan puluhan produk sekaligus di **Sales Pivot & Graph → Bar Chart**, beralihlah ke tampilan **Pivot** atau kelompokkan menurut **Product Category** maupun **Sales Team** agar grafik lebih mudah dibaca.
