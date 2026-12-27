---
schema: 1
id: user/master-data-contacts-products
title: "Kontak, Produk, Satuan Ukur, dan Data Referensi"
description: "Mengelola data master bersama untuk pelanggan, pemasok, produk, varian, satuan ukur, dan mata uang yang dipakai di seluruh modul ERPForAll."
audience: "functional"
kind: "task"
module: "product"
version: "next"
lang: "id"
source_hash: "80b3829104372af1055bf3dd169ffa698293fba65862102f77da9ded95c21e63"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Kontak, Produk, Satuan Ukur, dan Data Referensi

Data master yang rapi menjaga konsistensi antara Penjualan, Pembelian, Inventaris, dan Akuntansi. Pelanggan dan pemasok berbagi satu direktori **Contacts**, sedangkan barang fisik dan jasa berbagi satu katalog **Products** lengkap dengan varian, harga, pelacakan, dan satuan ukur.

<a id="manage-contacts"></a>
## Mengelola Kontak (Pelanggan dan Pemasok)

1. Buka **Contacts** dari bilah samping untuk langsung masuk ke **Contacts Overview** (menampilkan kartu penghitung **Companies** dan **Individuals** di atas direktori), atau buka **Sales → Orders → Customers** / **Purchase → Orders → Vendors**—menu **Purchase → Orders → Vendors** otomatis mengaktifkan filter chip **Vendors** yang dapat dilepas dengan klik `×` untuk melihat seluruh kontak.
2. Beralih antara tampilan **List** dan **Kanban** lewat tombol pengalih tampilan di kanan atas, cari berdasarkan nama, email, telepon, referensi, atau NPWP/Tax ID, atau saring dengan filter **Companies**, **Individuals**, maupun **Archived**. Anda juga dapat mengimpor kontak massal melalui **Import / Export → Import records** (lihat [Impor & Ekspor Data Terpandu](data-import-and-export.md)).
3. Klik **New** (atau buka kontak yang ada) untuk mengisi:
   * **Type**: Tentukan apakah kontak berupa perusahaan atau perorangan (kontak perorangan dapat dikaitkan ke perusahaan induk agar mewarisi alamat penagihan dan pengiriman).
   * **Alamat & NPWP/Tax ID**: Lengkapi jalan, kota, kode pos, negara, dan Tax ID agar faktur dan laporan pajak terisi akurat.
   * **Detail Kontak**: Simpan nomor telepon, ponsel, email, situs web, dan tag untuk pengelompokan.
   * **Default Akuntansi & Pembayaran**: Tetapkan termin pembayaran, posisi fiskal, dan rekening bank untuk transaksi piutang/utang.
   * **Chatter & Aktivitas**: Catat memo internal, kirim pesan/email eksternal, dan klik **Activity** untuk menjadwalkan pengingat tindak lanjut langsung pada kontak.
4. Klik **Save**. Seluruh modul langsung menggunakan data kontak terbaru ini.

![Contacts mendukung tampilan List dan Kanban lengkap dengan filter Companies serta Individuals.](../../../assets/user-manual/getting-started/contacts-kanban.webp)

![Form Kontak menyatukan detail perusahaan, alamat, nomor pajak, serta riwayat chatter dan aktivitas untuk Penjualan, Pembelian, dan Akuntansi.](../../../assets/user-manual/getting-started/contacts-form.webp)

<a id="manage-products"></a>
## Mengelola Produk dan Varian Produk

Daftar produk dapat dibuka melalui **Sales → Products → Products**, **Purchase → Products → Products**, atau **Inventory → Products → Products**:

1. Klik **New** untuk membuat template produk baru, atau pilih produk yang ada untuk diubah.
2. Pada tab **General Information**, atur:
   * **Product Type**:
     * **Goods (Storable / Stockable)**: Dilacak di lokasi gudang lengkap dengan stok on-hand, penerimaan, pengiriman, dan valuasi persediaan.
     * **Consumable**: Barang habis pakai yang dapat dikirim/diterima tanpa pemblokiran stok ketat.
     * **Service**: Jasa non-fisik (konsultasi, perawatan, ongkos kirim, langganan) tanpa transfer gudang.
   * **Sales Price & Cost**: Harga jual standar dan harga pokok/biaya untuk perhitungan margin serta valuasi stok.
   * **Internal Reference & Barcode**: Kode SKU dan barcode (EAN/GS1) untuk pencarian cepat pada pesanan dan pemindaian gudang.
   * **Product Category & Units of Measure**: Menentukan akun akuntansi default serta satuan stok vs satuan pembelian.
3. Pada tab **Attributes & Variants**, tambahkan atribut (seperti Warna, Ukuran, atau Kapasitas) untuk menghasilkan **Product Variants** otomatis. Lihat seluruh varian di **Products → Product Variants**.
4. Gunakan tab khusus komersial, pengadaan, gudang, dan pajak pada form produk:
   * **Sales**: Mengatur **Invoicing Policy** (berdasarkan kuantitas dipesan vs terkirim) serta opsi penjualan.
   * **Purchase**: Mengatur kontrol penagihan pemasok (**Purchase Method**), daftar harga pemasok, dan peringatan pembelian.
   * Di **Inventory**, atur **Traceability** (`No Tracking`, `By Lots`, `By Unique Serial Number`), **Expiration Date** jika aktif, rute **Buy** untuk pengisian ulang lewat pesanan pembelian, serta berat dan volume.
   * **Accounting**: Menetapkan **Customer Taxes** dan **Vendor Taxes** bawaan yang otomatis terpasang pada pesanan dan faktur.
5. Gunakan tombol pintar di bagian atas (**On Hand**, **Forecasted**, **Moves**, **Reordering**) untuk memeriksa posisi stok gudang langsung dari kartu produk.

![Form Produk menata tab General Information, Attributes & Variants, Sales, Purchase, Inventory, dan Accounting berdampingan dengan tombol pintar stok gudang.](../../../assets/user-manual/getting-started/product-form.webp)

<a id="uom-and-currencies"></a>
## Satuan Ukur, Mata Uang, dan Bahasa

Administrator mengelola tabel referensi bersama di **Settings → Reference Data**:

* **Units of Measure**: Mendefinisikan kategori satuan (Unit, Berat, Panjang, Volume, Waktu) beserta rasio konversinya (misalnya `1 Lusin = 12 Unit` atau `1 Dus = 24 Unit`) sehingga pembelian per dus otomatis dikonversi menjadi unit saat masuk gudang.
* **Currencies**: Mengaktifkan mata uang asing, mengatur simbol/pembulatan, serta mencatat kurs harian untuk daftar harga multi-mata uang, faktur, tagihan pemasok, dan konsolidasi grup. Manajer akuntansi juga bisa memasukkan kurs biasa perusahaan melalui **Accounting → More → Configuration → Exchange Rates**.
* **Languages**: Mengaktifkan bahasa antarmuka dan dokumen (seperti Inggris dan Indonesia) agar pengguna dapat mengganti bahasa UI maupun mencetak dokumen sesuai bahasa mitra.
* **Barcode Rules**: Mengatur nomenklatur barcode (termasuk GS1) untuk pembacaan otomatis saat pemindaian di gudang.

<a id="best-practices"></a>
## Praktik Terbaik Kebersihan Data Master

* **Hindari Duplikasi Mitra**: Selalu cari berdasarkan nama atau Tax ID sebelum membuat kontak baru agar saldo piutang dan utang tetap terkonsolidasi pada satu buku pembantu mitra.
* Pilih pelacakan **By Lots** atau **By Unique Serial Number** sebelum penerimaan pertama. Stok yang sudah ada mempertahankan pelacakan lama sehingga tidak bisa dipesan atau dikirim. Formulir menampilkan peringatan. Untuk memperbaikinya, Inventory Administrator menghitung baris itu menjadi nol di **Physical Inventory**, lalu mencatat jumlah yang sama melalui **Record Stock Count** dengan lot atau nomor seri yang sesuai, atau tanpa nomor bila pelacakan dimatikan.
* Pilih satuan utama sebelum pergerakan stok pertama. Stok, perpindahan dan aturan pengisian ulang menyimpan kuantitas dalam satuan utama sehingga Anda tidak dapat mengubahnya setelah data itu ada. Tambahkan satuan lain di **Additional Units** atau arsipkan produk dan buat produk baru dengan satuan yang benar.
* Aktifkan **Track Inventory** sebelum transfer pertama. Opsi ini terkunci selama produk masih berada dalam transfer terbuka atau memiliki stok. Pesan yang muncul menjelaskan apa yang perlu diselesaikan dahulu.
* **Selaraskan Kategori Produk dengan Akuntansi**: Kelompokkan produk ke kategori yang jelas (misalnya *Bahan Baku*, *Barang Jadi*, *Perlengkapan Kantor*, *Jasa*) agar laporan Penjualan, Valuasi Stok, dan Laba Rugi tetap rapi.
