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
source_hash: "7f91c91843fa862ab36fb52997d8a5142ab0770ec0d59988a664e58e7bbb90bd"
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
   * **Price Rules** memungkinkan aturan per produk, varian atau kategori dengan **Minimum Quantity**, **Validity Dates** serta **Fixed Price**, **Percentage Discount** atau **Formula / Surcharge**. Dua metode terakhir dapat memakai harga jual, biaya atau daftar harga lain sebagai dasar. Anda bisa membulatkan hasilnya dan membatasi margin dengan **Minimum Margin** serta **Maximum Margin**. Untuk harga sebesar biaya ditambah 25%, pilih **Formula / Surcharge** dengan dasar **Cost** lalu isi **Price Markup** sebesar 25.
     Selama masa berlakunya, aturan bertanggal mengungguli aturan permanen untuk produk dan kuantitas yang sama.
3. Tetapkan daftar harga bawaan pada kartu kontak pelanggan atau pilih langsung saat menyusun penawaran.
4. Jika ukuran atau warna tertentu lebih mahal, buka produk dan isi **Attributes & Variants → Extra Prices**. Nilai itu ditambahkan ke harga jual varian yang sesuai. Atribut yang tidak membuat varian tidak tercantum di sini. Harga jual varian hanya bisa diketik langsung bila produk memiliki satu varian.

![Daftar Harga mengelola tingkatan harga grosir, VIP, reseller, dan mata uang asing secara otomatis pada penawaran.](../../../assets/user-manual/sales/pricelists.webp)

<a id="discounts-templates-teams"></a>
## Diskon & Loyalitas, Template Penawaran, dan Tim Penjualan

* Buka **Sales → Products → Discounts & Loyalty** untuk mengatur promosi yang diterapkan tenaga penjual melalui **Coupon**. Program dapat memakai kode promo pada aturan, kupon dari **Generate Coupon** atau kartu yang poinnya diisi oleh Sales Administrator. Promosi tidak diterapkan otomatis dan pesanan tidak menghasilkan poin.
  * **Minimum Quantity** menghitung produk dalam satuan dasarnya. Dua lusin berarti 24 buah. Sistem mengabaikan jasa tanpa produk dan baris diskon. **Minimum Purchase** dibandingkan dengan nilai sebelum pajak dan kupon.
  * Kode promo, kupon atau kartu berlaku sekali per penawaran. **Duplicate** tidak menyalin diskonnya.
  * Untuk mengembalikan poin kupon atau kartu, hapus semua baris diskonnya atau ubah kuantitasnya menjadi 0 pada pesanan terkonfirmasi. Membatalkan atau menghapus pesanan juga mengembalikan poin. Jika pesanan dibuka lagi sebagai penawaran, terapkan kembali kodenya.
  * Perubahan penawaran tidak menghitung ulang diskon. Sistem menolak konfirmasi bila barang tidak lagi memenuhi minimum, kupon milik pelanggan lain atau diskon melebihi nilai barang maupun batas persentasenya. Sistem memakai minimum dan persentase yang berlaku hari itu tanpa memeriksa ulang tanggal promosi. Setelah menambah barang, hapus baris diskon lalu terapkan kembali kode agar diskon persentase mencakup tambahan tersebut.
  * Imbalan **Percent (%)** dan **Global Discount (%)** memotong harga yang dilihat pelanggan dan mengikuti pajak barang. Jika harga termasuk pajak, potongannya juga termasuk pajak.
  * **Fixed Amount on Order** dan **Minimum Purchase** memakai mata uang perusahaan. Untuk penawaran dengan mata uang lain, sistem mengonversinya pada tanggal pesanan. Potongan tetap mengikuti harga baris, termasuk pajak bila harga sudah mencakupnya.
  * Diskon atau kupon ditagihkan bersama barang. Faktur pengiriman sebagian memuat diskon secara proporsional. Kredit retur mengikuti nilai yang dibayar pelanggan setelah bagian diskonnya dikurangkan.
  * Jika penawaran beralih ke daftar harga bermata uang lain, sistem menghitung ulang harga produk serta mengonversi baris diskon, kupon, biaya manual dan produk opsional dengan harga khusus pada tanggal pesanan.
  * Jika posisi fiskal berubah karena pilihan langsung, pelanggan baru atau alamat pengiriman baru, pajak baris mengikuti posisi itu. Baris tanpa pajak tetap tanpa pajak. Periksa kembali pajak yang diubah secara manual.
* **Quotation Templates** (**Sales → Configuration → Quotation Templates**): Menyusun paket produk standar, layanan berkala, masa berlaku, dan produk opsional (misalnya *Office Starter Pack* atau *Managed IT Support*) agar penawaran tersusun cepat dan seragam.
* **Sales Teams** (**Sales → Configuration → Sales Teams**): Mengelompokkan tenaga penjual berdasarkan wilayah, kanal, atau segmen beserta pimpinan tim dan target penagihan bulanan.
* Di **Sales → Configuration → Settings**, atur diskon, daftar harga, margin, templat penawaran dan penguncian pesanan terkonfirmasi. Atur **Default Invoicing Policy** berdasarkan kuantitas dipesan atau terkirim di **Settings → Users & Companies → Companies**. Produk baru mengikuti kebijakan perusahaan itu, demikian juga baris tanpa produk kecuali diskon dan kupon.

<a id="sales-reporting"></a>
## Menganalisis Pendapatan dan Margin lewat Laporan Penjualan

Buka **Sales → Reporting** untuk meninjau kinerja komersial dari tiga sudut pandang:

1. **Sales Report**: Laporan hierarkis dinamis yang merangkum penjualan terkonfirmasi per pelanggan dan pesanan lengkap dengan filter periode, drill-down ke pesanan, serta ekspor PDF/XLSX. Penawaran dan pesanan yang dibatalkan tidak dihitung. Pesanan bermata uang asing dikonversi menggunakan kurs tersimpan per pesanan dan dibulatkan per pesanan dalam mata uang perusahaan agar baris rincian, subtotal pelanggan, dan total keseluruhan selalu tepat cocok.
2. **Sales by Product** merinci penjualan terkonfirmasi dan penawaran terbuka per produk beserta **Qty**, **Untaxed**, **Margin** dan **`Margin %`** untuk perbandingan antarperiode. Laporan ini memakai pesanan terkonfirmasi dan tanggal pesanan yang sama dengan **Sales Report**. Pembulatan mata uang asing dilakukan per baris di sini dan per pesanan di **Sales Report**, sehingga totalnya dapat berbeda beberapa sen.
3. **Sales Pivot & Graph (`Sales Analysis`)**: Tampilan **List**, **Pivot**, dan **Graph** (Grafik Batang dengan label sumbu-X miring yang rapi, Garis, dan Lingkaran) interaktif untuk membedah omzet, kuantitas, dan margin per tenaga penjual, tim, pelanggan, produk, atau bulan. Nilai memakai mata uang perusahaan pemilik pesanan. Pilih satu perusahaan bila mata uangnya berbeda.

Kuantitas ditampilkan dalam satuan dasar produk. Satu karton berisi 24 buah dihitung sebagai 24 buah. Hanya tampilan **List** yang menampilkan kuantitas dan nilai sesuai pesanan.

![Sales Report merangkum total penjualan per pelanggan lengkap dengan filter periode, drill-down pesanan, dan opsi ekspor.](../../../assets/user-manual/sales/sales-report.webp)

![Sales by Product menampilkan kuantitas, pendapatan sebelum pajak, margin kotor, dan Margin % per produk untuk Confirmed Sales dan Open Quotations.](../../../assets/user-manual/sales/sales-by-product-margin.webp)

![Sales Pivot & Graph memungkinkan pimpinan komersial menyilang-tabelkan omzet, kuantitas, dan margin berdasarkan produk, tim, dan periode.](../../../assets/user-manual/sales/sales-pivot.webp)

<a id="troubleshooting"></a>
## Mengatasi Kendala Harga dan Laporan Penjualan

* **Aturan Daftar Harga Tidak Berlaku pada Penawaran**: Periksa **Minimum Quantity**, **Start/End Date**, dan **Currency** pada aturan daftar harga, serta pastikan produk atau kategori baris sesuai.
* **Label Sumbu-X Padat pada Grafik Batang**: Saat menampilkan puluhan produk sekaligus di **Sales Pivot & Graph → Bar Chart**, beralihlah ke tampilan **Pivot** atau kelompokkan menurut **Product Category** maupun **Sales Team** agar grafik lebih mudah dibaca.
