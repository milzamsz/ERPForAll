---
schema: 1
id: user/data-import-and-export
title: "Impor Data Terpandu, Template, dan Ekspor Terkonfigurasi"
description: "Mengunduh template impor CSV atau Excel, memetakan kolom dengan validasi uji coba (dry-run) sebelum impor, serta mengekspor daftar tersaring ke CSV atau Excel."
audience: "functional"
kind: "task"
module: "web"
version: "next"
lang: "id"
source_hash: "a85de276f118a19a8cb406ace46a8a5aa76ca2ae01e4787cbf68b9db2a76a7cc"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Impor Data Terpandu, Template, dan Ekspor Terkonfigurasi

ERPForAll menyediakan menu **Import / Export** bawaan pada tampilan daftar agar tim dapat mengunggah data master (seperti Kontak, Produk, Bagan Akun, atau Saldo Awal) dari spreadsheet menggunakan template siap pakai dan validasi uji coba, maupun mengekspor daftar tersaring ke berkas **CSV** dan **Excel (`.xlsx`)**.

<a id="download-templates"></a>
## Mengunduh Template Impor

1. Buka tampilan daftar untuk data yang ingin diimpor (misalnya **Contacts**, **Sales → Products → Products**, atau **Accounting → Configuration → Chart of Accounts**).
2. Klik **Import / Export** di sebelah tombol **+ New** lalu pilih **Import records**.
3. Klik **Download Excel (`.xlsx`) template** atau **Download CSV (`.csv`) template** untuk mendapatkan berkas siap isi dengan header kolom yang valid (model seperti **Contacts** juga menyediakan panduan contoh pengisian).
4. Isi baris data Anda di Excel, LibreOffice Calc, atau Google Sheets tanpa mengubah baris header.

![Dialog terpandu Import records menyediakan tombol unduh template Excel dan CSV sekali klik beserta area unggah berkas.](../../../assets/user-manual/getting-started/guided-import-dialog.webp)

<a id="guided-import"></a>
## Mengunggah, Memetakan Kolom, Menguji, dan Mengimpor Data

1. Pada dialog **Import records**, seret dan lepas berkas `.csv` atau `.xlsx` Anda (maksimal **10 MB**) atau klik untuk memilih berkas dari komputer.
2. **Pilih Lembar Kerja (khusus `.xlsx`)**: Jika berkas Excel memiliki lebih dari satu sheet, pilih lembar yang berisi data Anda untuk menampilkan pratinjau baris.
3. **Tinjau Pemetaan Kolom**:
   * ERPForAll otomatis mencocokkan nama teknis field terlebih dahulu, disusul label field yang tidak ambigu, lalu menampilkan pratinjau baris awal langsung di dialog.
   * Jalur relasi teknis (seperti `parent_id/name` atau `category_id/.id`) dipertahankan dan divalidasi oleh server.
   * Untuk kolom yang belum cocok, pilih field ERP tujuan melalui dropdown kolom atau biarkan tidak terpetakan agar kolom dilewati.
   * **Decimal separator** (khusus `.csv`) menentukan pemisah desimal. ERPForAll mengusulkan pemisah sesuai bahasa Anda. Dengan **Comma**, `750.000` berarti tujuh ratus lima puluh ribu dan `12,5` berarti dua belas setengah. Dengan **Point**, `750.000` berarti tujuh ratus lima puluh. Berkas ekspor ERPForAll memakai titik. Jika angka tidak sesuai format, sistem menolak impor dan menyebutkan barisnya.
4. **Jalankan Validasi Uji Coba (`Test`)**:
   * Klik **Test** sebelum menyimpan data. ERPForAll memvalidasi seluruh baris—memeriksa field wajib, tipe data, aturan perusahaan, dan tautan relasi—tanpa menulis ke database.
   * Perbaiki galat baris yang dilaporkan pada berkas atau pemetaan kolom Anda, lalu jalankan **Test** kembali hingga lolos bersih.
5. **Simpan Data (`Import`)**:
   * Klik **Import** untuk membuat atau memperbarui data dalam satu proses tervalidasi. Baris dengan External ID (`id`) yang sudah ada memperbarui data terkait. Setelah selesai, ERPForAll menampilkan jumlah data terimpor dan menyegarkan daftar.

<a id="records-with-lines"></a>
### Dokumen dengan baris rincian

Masukkan pesanan beserta rinciannya dalam satu berkas dengan kolom seperti `id`, `partner_id`, `order_line/id`, `order_line/product_id` dan `order_line/price_unit`. Baris pertama memuat data pesanan dan rincian pertama. Untuk rincian berikutnya, kosongkan semua kolom pesanan, termasuk `id`.

Beri setiap rincian External ID tersendiri di `order_line/id`. Saat Anda memperbaiki dan mengimpor ulang berkas, sistem memperbarui rincian yang dikenal dan menambahkan rincian baru. Untuk pesanan yang sudah ada, sistem menolak rincian tanpa External ID agar tidak tercatat dua kali. Jika hanya ingin mengoreksi data pesanan, hilangkan kolom rincian atau pilih **Ignore column**.

<a id="batch-monitor"></a>
## Memantau impor beberapa berkas

1. Petakan dan uji satu berkas contoh di **Import records**. Buka **Batch monitor**, beri nama pemetaan lalu klik **Save current mapping**. Pilih nama baru jika kolom, pembatas kolom, pemisah desimal atau lembar kerja berubah. Pemetaan lama tanpa pemisah desimal menolak angka ambigu seperti `1.500`. Simpan pemetaan baru untuk berkas tersebut.
2. Pilih pemetaan tersimpan beserta paling banyak 200 berkas CSV atau Excel (maksimal 10 MiB per berkas). Klik **Queue files**. Setiap berkas diproses terpisah. Jika koneksi terputus, muat ulang untuk memeriksa statusnya.
3. Buka **Attempts** untuk memeriksa riwayat, termasuk catatan pada berkas yang berhasil diimpor. Jika suatu nama cocok dengan beberapa data, sistem memakai kecocokan pertama dan mencatat jumlah kasus beserta baris dan kolom pertama yang terdampak. Periksa hasilnya atau petakan External ID sebagai pengganti nama. Perbaiki berkas yang ditolak tanpa mengganti namanya, pilih kembali lalu klik **Retry failed files only**. Sistem melewati berkas yang sudah berhasil meski dipilih lagi. Gunakan nama baru hanya untuk data bisnis yang benar-benar baru.

Monitor menampilkan 200 berkas terakhir Anda untuk model dan perusahaan aktif. Identitas berkas terdiri dari perusahaan, model, sumber, profil pemetaan, dan nama berkas. Isi berkas yang sudah berhasil tidak bisa diganti. Penggantian berkas yang gagal tetap menyimpan riwayat percobaan sebelumnya.

Jika berkas tetap mengantre, minta administrator memastikan pekerja latar belakang memproses `web.import_batch`. Pekerja dapat berjalan terpisah atau di dalam aplikasi dengan `jobs_run_in_app = true`.

<a id="configurable-export"></a>
## Mengekspor Daftar Tersaring ke CSV atau Excel

1. Buka tampilan daftar mana pun lalu terapkan filter pencarian, pengelompokan, atau centang baris tertentu bila hanya ingin mengekspor sebagian data.
2. Klik **Import / Export → Export**.
3. Pilih **Format Ekspor**:
   * **CSV (`.csv`)**: Berkas teks UTF-8 ringan untuk skrip maupun integrasi sistem.
   * **Excel (`.xlsx`)**: Workbook spreadsheet native dengan header kolom rapi siap analisis.
4. Pilih, tambah, hapus, atau ubah urutan field yang ingin disertakan pada berkas hasil ekspor.
5. Klik **Export** untuk langsung mengunduh berkasnya.

<a id="open-orders-at-the-cut-over"></a>
## Pesanan terbuka saat berpindah sistem

Administrator migrasi dapat memulihkan pesanan penjualan terbuka yang memiliki satu pengiriman langsung
yang sudah selesai dan satu atau beberapa faktur yang sudah diposting. Setiap baris harus berisi barang stok
tanpa pelacakan lot atau nomor seri. Jumlah terkirim dan tertagih harus sama dan lebih dari nol pada setiap baris.
Pertahankan kebijakan penagihan asli tiap baris. Setidaknya satu baris masih harus memiliki sisa untuk dikirim.
Jalur ini tidak mendukung retur, paket produk, nota kredit, uang muka, atau persetujuan lokal sebelumnya.

Gunakan **Trade History Migration** dengan **Sales Inventory** terpasang. Saat memanggil `restore_invoiced_sale`,
sertakan identitas dan bukti asli, nilai `sale` untuk `state`, nilai `true` untuk `source_has_stock_moves`,
daftar `transfers` dan `invoices`, serta `invoice_policy` bernilai `order` atau `delivery` pada setiap baris.
Jika permintaan diulang dengan bukti yang sama, sistem mengembalikan tanda terima yang sama.
Pesanan hasil pemulihan tidak terkunci. Pemulihan tidak membuat reservasi, pengiriman, atau faktur baru.
Setelah memeriksa pesanan, pilih **Create Delivery** untuk menyiapkan sisa barang.
Kebijakan penagihan menentukan kapan sisa barang dapat ditagih.

Misalnya, jika enam dari sepuluh unit sudah dikirim dan ditagih, pulihkan pesanan berisi sepuluh unit
dan tautkan enam unit ke dokumen asal. **Create Delivery** akan menyiapkan empat unit.

Jika bukti belum lengkap atau pesanan tidak memenuhi persyaratan tersebut, cukup impor sisanya.

1. Impor penawaran baru untuk jumlah yang belum dikirim. Masukkan nomor pesanan lama di **Customer Reference** lalu konfirmasi pesanan. Untuk pesanan pembelian, masukkan jumlah yang belum diterima dan gunakan **Vendor Reference**.
2. Jangan masukkan jumlah yang sudah dikirim atau diterima. Stok awal sudah mencerminkannya sehingga memasukkannya lagi akan menggandakan perpindahan dan penagihan.
3. Untuk barang yang sudah ditagih tetapi belum dikirim, buat baris terpisah dengan harga satuan 0 agar pelanggan tidak ditagih dua kali. Lakukan hal yang sama untuk barang yang sudah ditagih pemasok tetapi belum diterima.
4. Masukkan faktur dan tagihan yang belum dibayar, nilai barang pada langkah 3, dan uang muka pelanggan atau pemasok melalui saldo awal.

Jika belum ada pengiriman, penerimaan atau faktur, impor seluruh kuantitas lalu konfirmasi pesanan.

Alat migrasi juga dapat memulihkan pesanan pembelian yang diterima sebagian beserta penerimaan aslinya jika stok barang tidak dilacak. Pesanan tersebut mempertahankan jumlah yang sudah diterima dan memperoleh dokumen penerimaan terbuka untuk sisanya.

<a id="best-practices"></a>
## Praktik Terbaik dan Mengatasi Kendala Impor & Ekspor

* **Selalu Jalankan `Test` Terlebih Dahulu**: Validasi uji coba menangkap field wajib kosong, format tanggal keliru, atau nama relasi yang belum terdaftar sebelum ada data tersimpan.
* **Perhatikan Batas Ukuran 10 MB**: Untuk migrasi berskala besar, pecah spreadsheet menjadi beberapa berkas lebih kecil (misalnya 2.000–5.000 baris per berkas) agar validasi cepat dan mudah diaudit.
* **Impor Data Induk Sebelum Data Anak**: Impor Perusahaan sebelum Kontak perorangan di bawahnya, Kategori Produk sebelum Produk, dan Produk sebelum Stok Awal atau Pesanan agar pencarian relasi langsung berhasil.
* **Hak Akses Tetap Berlaku**: Impor dan ekspor mematuhi izin model, record, dan perusahaan akun Anda; Anda hanya dapat mengimpor data yang berhak Anda buat atau ubah.
