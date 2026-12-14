---
schema: 1
id: user/purchasing-agreements-and-controls
title: "Perjanjian Pembelian, RFQ Alternatif, Daftar Harga, dan Analitik"
description: "Mengatur Pengaturan Pembelian, mengelola Daftar Harga Pemasok, menyusun Perjanjian Pembelian (Blanket Order), membandingkan RFQ Alternatif, serta menganalisis belanja lewat Laporan Pembelian."
audience: "functional"
kind: "task"
module: "purchase"
version: "next"
lang: "id"
source_hash: "0b4721d55abb8c59ed71a3554c3c7b4e0ee463ef3e7199c7ef0bff504604be83"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Perjanjian Pembelian, RFQ Alternatif, Daftar Harga, dan Analitik

Selain pesanan pembelian satuan, ERPForAll membantu tim pengadaan menstandardisasi harga pemasok, menjalankan tender kompetitif dengan RFQ Alternatif, menyepakati Blanket Order jangka panjang, menerapkan kontrol persetujuan dan pencocokan 3 arah, serta memantau belanja lewat Laporan Pembelian dinamis.

<a id="purchase-settings"></a>
## Mengatur Kontrol dan Pengaturan Pembelian

Buka **Purchase → Configuration → Settings** (membutuhkan peran Purchase Administrator / Settings Administration) untuk mengatur kebijakan pengadaan perusahaan:

* **Order Approval**: Mewajibkan persetujuan kedua manajer (**Approve Order**) setiap kali nilai PO melampaui ambang batas tertentu (misalnya `$5,000`).
* **Lock Confirmed Orders**: Mengunci PO terkonfirmasi otomatis agar tidak dapat diubah lagi, atau membiarkannya tetap dapat disunting sesuai kebutuhan operasional.
* **Three-Way Bill Matching**: Memeriksa kesesuaian kuantitas **Dipesan (Ordered)**, **Diterima (Received)**, dan **Ditagih (Billed)** pada Tagihan Pemasok agar tim Utang langsung melihat status **Matched** sebelum membayar.
* **Days to Purchase**: Cadangan waktu tunggu yang dipakai aturan pengisian ulang otomatis agar RFQ diterbitkan sebelum stok habis.

![Pengaturan Pembelian menyatukan batas persetujuan, penguncian pesanan, pencocokan tagihan 3 arah, dan waktu tunggu pengadaan.](../../../assets/user-manual/purchasing/purchase-settings.webp)

<a id="vendor-pricelists"></a>
## Mengelola Daftar Harga Pemasok (Vendor Pricelists)

1. Buka **Purchase → Products → Vendor Pricelists** untuk melihat seluruh harga kesepakatan pemasok lintas produk.
2. Klik **New** untuk menambahkan aturan harga pemasok:
   * **Vendor** dan **Product** (beserta nama/kode produk milik pemasok bila perlu).
   * **Minimum Quantity**: Ambang kuantitas bertingkat (misalnya harga satuan `1` unit vs harga grosir `50` unit).
   * **Unit Price**, **Currency**, **Delivery Lead Time (hari)**, dan masa berlaku (**Validity**) opsional.
3. Setiap kali pembeli memilih produk pada RFQ baru—atau saat Replenishment gudang membuat RFQ otomatis—ERPForAll memilih pemasok dan harga satuan paling sesuai secara otomatis.

![Daftar Harga Pemasok menyimpan tingkatan volume, mata uang, harga kesepakatan, dan waktu kirim pemasok.](../../../assets/user-manual/purchasing/vendor-pricelists.webp)

<a id="purchase-agreements"></a>
## Menyusun Perjanjian Pembelian (Blanket Order)

Gunakan **Purchase Agreements** untuk mengunci harga kontrak dan target kuantitas bersama pemasok selama periode tertentu:

1. Buka **Purchase → Orders → Purchase Agreements** lalu klik **New**.
2. Pilih **Agreement Type** (*Blanket Order* atau *Purchase Template*), pilih **Vendor**, tentukan masa kontrak, dan tambahkan baris produk beserta kuantitas target dan harga satuan.
3. Klik **Save** lalu **Confirm** (mendapat nomor urut seperti `PA00001`).
4. Saat membutuhkan pengiriman bertahap, buat RFQ yang tertaut ke perjanjian tersebut agar harga kontrak otomatis tersalin dan total pemesanan terakumulasi terhadap target perjanjian.

![Perjanjian Pembelian (Blanket Order) terkonfirmasi melacak produk kontrak pemasok, target kuantitas, dan harga satuan yang disepakati.](../../../assets/user-manual/purchasing/purchase-agreement.webp)

<a id="alternative-rfqs"></a>
## Membandingkan RFQ Alternatif Berdampingan

Untuk meminta penawaran kompetitif dari beberapa pemasok atas kebutuhan yang sama:

1. Buka draf RFQ (misalnya `PO00023`) lalu klik **Alternative** (atau **Create Alternative**).
2. Pilih **Alternative Vendor** yang berada pada perusahaan aktif (atau kontak bersama lintas perusahaan) lalu konfirmasi untuk membentuk RFQ alternatif tertaut (misalnya `PO00024`).
3. Isi penawaran harga dan waktu kirim dari masing-masing pemasok pada RFQ terkait.
4. Klik **Compare Product Lines** (atau buka tampilan perbandingan **Alternatives**) untuk membandingkan harga satuan, kuantitas, mata uang, dan jadwal tiba berdampingan lalu pilih penawaran terbaik untuk dikonfirmasi.

![Perbandingan RFQ Alternatif menampilkan penawaran beberapa pemasok secara berdampingan agar pembeli dapat memilih penawaran terbaik.](../../../assets/user-manual/purchasing/compare-alternatives.webp)

<a id="purchase-analytics"></a>
## Menganalisis Belanja dengan Laporan Pembelian

Buka **Purchase → Reporting** untuk memantau kinerja pengadaan melalui tiga tampilan:

* **Purchase Report**: Laporan hierarkis dinamis yang merangkum total belanja per pemasok dan nomor PO lengkap dengan filter periode, perbandingan, drill-down, serta ekspor PDF/XLSX. Pesanan pembelian bermata uang asing dikonversi menggunakan kurs tersimpan per pesanan dan dibulatkan per pesanan dalam mata uang perusahaan agar baris rincian, subtotal pemasok, dan total keseluruhan selalu cocok.
* **Purchases by Product**: Melacak total **Ordered**, **Received**, **Billed**, dan **Untaxed** per produk untuk mendeteksi antrean penerimaan maupun penagihan yang tertunda.
* **Purchase Pivot & Graph**: Analisis **List**, **Pivot**, dan **Graph** interaktif untuk membedah belanja berdasarkan pemasok, pembeli, kategori produk, tanggal pesanan, atau status.

![Purchase Report merangkum total belanja pengadaan berdasarkan pemasok dan pesanan lengkap dengan filter serta ekspor.](../../../assets/user-manual/purchasing/purchase-report.webp)

<a id="troubleshooting"></a>
## Mengatasi Kendala Perjanjian & RFQ Alternatif

* **Cakupan Pemasok Alternatif**: Pemilih **Alternative Vendor** otomatis dibatasi pada kontak milik perusahaan aktif (atau kontak bersama lintas perusahaan) untuk mencegah kesalahan posting antarperusahaan.
* **Menyaring Direktori Pemasok**: Menu **Purchase → Orders → Vendors** otomatis mengaktifkan chip filter **Vendors** (menampilkan kontak yang memiliki pesanan pembelian atau daftar harga pemasok). Klik `×` pada chip tersebut jika Anda ingin melihat seluruh kontak.
