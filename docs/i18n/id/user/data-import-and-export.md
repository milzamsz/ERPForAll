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
source_hash: "604e1672db17b97a015a996d99b6dd75ecc36762b6dc3d1ed8c7f271028c7893"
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
4. **Jalankan Validasi Uji Coba (`Test`)**:
   * Klik **Test** sebelum menyimpan data. ERPForAll memvalidasi seluruh baris—memeriksa field wajib, tipe data, aturan perusahaan, dan tautan relasi—tanpa menulis ke database.
   * Perbaiki galat baris yang dilaporkan pada berkas atau pemetaan kolom Anda, lalu jalankan **Test** kembali hingga lolos bersih.
5. **Simpan Data (`Import`)**:
   * Klik **Import** untuk membuat atau memperbarui data dalam satu proses tervalidasi. Setelah selesai, ERPForAll menampilkan jumlah baris terimpor dan menyegarkan daftar otomatis.

<a id="batch-monitor"></a>
## Memantau impor beberapa berkas

1. Petakan dan uji satu berkas contoh di **Import records**. Buka **Batch monitor**, beri nama pemetaan lalu klik **Save current mapping**. Gunakan nama baru jika kolom, pemisah atau lembar kerja berubah.
2. Pilih pemetaan tersimpan beserta paling banyak 200 berkas CSV atau Excel (maksimal 10 MiB per berkas). Klik **Queue files**. Setiap berkas diproses terpisah. Jika koneksi terputus, muat ulang untuk memeriksa statusnya.
3. Buka **Attempts** untuk melihat riwayat. Perbaiki berkas yang ditolak tanpa mengubah namanya, pilih kembali lalu klik **Retry failed files only**. Sistem melewati berkas yang sudah berhasil meski terpilih lagi. Gunakan nama baru hanya untuk data bisnis baru.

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

<a id="best-practices"></a>
## Praktik Terbaik dan Mengatasi Kendala Impor & Ekspor

* **Selalu Jalankan `Test` Terlebih Dahulu**: Validasi uji coba menangkap field wajib kosong, format tanggal keliru, atau nama relasi yang belum terdaftar sebelum ada data tersimpan.
* **Perhatikan Batas Ukuran 10 MB**: Untuk migrasi berskala besar, pecah spreadsheet menjadi beberapa berkas lebih kecil (misalnya 2.000–5.000 baris per berkas) agar validasi cepat dan mudah diaudit.
* **Impor Data Induk Sebelum Data Anak**: Impor Perusahaan sebelum Kontak perorangan di bawahnya, Kategori Produk sebelum Produk, dan Produk sebelum Stok Awal atau Pesanan agar pencarian relasi langsung berhasil.
* **Hak Akses Tetap Berlaku**: Impor dan ekspor mematuhi izin model, record, dan perusahaan akun Anda; Anda hanya dapat mengimpor data yang berhak Anda buat atau ubah.
