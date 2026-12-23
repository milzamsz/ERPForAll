---
schema: 1
id: user/accounting-consolidation
title: "Konsolidasi Grup Multi-Perusahaan"
description: "Mengatur grup konsolidasi, membangun struktur Group FS Chart, menjalankan konsolidasi periode lengkap dengan penjabaran kurs (CTA), eliminasi antarperusahaan, dan NCI, serta meninjau laporan konsolidasian."
audience: "functional"
kind: "task"
module: "account"
version: "next"
lang: "id"
source_hash: "eac0da9289b50e39a962a4f28b12cf84921bed6ff2bc425596fcf90fe3000d36"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Konsolidasi Grup Multi-Perusahaan

Bila organisasi Anda menjalankan perusahaan induk beserta satu atau beberapa anak perusahaan—termasuk yang memiliki mata uang atau bagan akun lokal berbeda—gunakan **Group Consolidation** di dalam **Accounting** untuk menghasilkan laporan keuangan konsolidasian yang seimbang dengan jejak audit penuh.

<a id="before-starting"></a>
## Prasyarat

1. Pastikan **Group Consolidation** aktif di **Accounting → More → Configuration → Settings** (lihat [Controlling, Anggaran & Aset Tetap](accounting-controlling-budgets-assets.md#enable-enterprise-finance)).
2. Pastikan seluruh entitas anak telah terdaftar pada **Settings → Users & Companies → Companies** dan akun pengguna Anda memiliki izin akses ke induk serta anak perusahaan tersebut.
3. Perbarui kurs penutupan (closing) dan rata-rata (average) di **Settings → Reference Data → Currencies** untuk setiap anak perusahaan bermata uang asing.

<a id="configure-consolidation-group"></a>
## Mengatur Grup Konsolidasi dan Group FS Chart

1. Buka **Accounting → More → Consolidation → Consolidation Groups** lalu klik **New** (atau tinjau grup yang sudah ada).
2. Lengkapi header grup:
   * **Group Name & Code**: Nama dan kode grup pelaporan (misalnya `Holding Consolidated Group`).
   * **Reporting Currency**: Mata uang penyajian laporan konsolidasian.
3. Pada tab **Entities**, tambahkan entitas induk dan setiap anak perusahaan lengkap dengan:
   * **Consolidation Method**: *Full Consolidation* (entitas terkendali), *Proportional*, atau *Equity Method*.
   * **Ownership Percentage**: Persentase kepemilikan yang otomatis digunakan untuk menghitung **Kepentingan Nonpengendali (NCI)** bila kepemilikan di bawah 100%.
4. Klik **Bootstrap Group FS Chart** untuk membentuk struktur akun laporan grup standar (Aset, Liabilitas, Ekuitas, Pendapatan, Beban, CTA, dan NCI) lalu petakan akun lokal tiap entitas ke baris Group FS terkait.

<a id="run-consolidation"></a>
## Menjalankan Konsolidasi Periode

1. Buka **Accounting → More → Consolidation → Consolidation Runs** lalu klik **New**.
2. Pilih **Consolidation Group**, tentukan **Period** (tanggal awal dan akhir), serta deskripsi run (misalnya `Holding consolidation Jan–Nov 2026`).
3. Jalankan perhitungan konsolidasi. ERPForAll secara otomatis memproses:
   * **Penjabaran Kurs & CTA**: Menjabarkan pos neraca entitas asing pada kurs penutupan, pos laba rugi pada kurs rata-rata, serta modal saham dan pos historis lain pada kurs historis setiap entri, lalu mencatat selisihnya ke **Cumulative Translation Adjustment (CTA)**. Laba tahun-tahun sebelumnya memakai kurs rata-rata tahunnya sendiri.
   * **Eliminasi Antarperusahaan (IC)**: Mencocokkan dan mengeliminasi piutang/utang, pendapatan/beban, serta saldo internal antar anggota grup.
   * **Kepentingan Nonpengendali (NCI)**: Memisahkan porsi minoritas atas laba bersih dan ekuitas anak perusahaan sesuai persentase kepemilikan.
   * **Verifikasi Keseimbangan Otomatis**: Memastikan **Total Aset Konsolidasian = Total Liabilitas & Ekuitas Konsolidasian** (`Diff $0.00`).
4. Tinjau tab **Totals**, **Verification**, dan **Consolidation Ledger**, lalu kunci run konsolidasi setelah diaudit.

![Consolidation Run merangkum Total Aset, Liabilitas & Ekuitas, Laba Bersih grup, verifikasi saldo (selisih $0.00), dan entri buku besar konsolidasi.](../../../assets/user-manual/accounting/consolidation-run.webp)

<a id="historical-rates"></a>
### Kurs historis dan nilai tetap

* Masukkan kurs berjenis **Historical** pada atau sebelum tanggal setiap entri modal, dan kurs **Average** di dalam setiap tahun sebelumnya yang memiliki laba atau rugi. Kurs yang lebih baru tidak pernah dipakai.
* Jika grup mengizinkan **Fallback to Spot Rate**, kurs historis yang tidak ada diganti kurs spot hari itu, dan **Rate Warnings** pada run menyebutkannya. Kurs rata-rata tahun sebelumnya yang tidak ada menghentikan run.
* Untuk ekuitas dari sebelum akuisisi atau sebelum kurs pertama yang diketahui, tambahkan baris pada tab **Fixed Group Amounts** di grup: perusahaan, akun, hari terakhir yang dicakup, dan nilainya dalam mata uang grup. Kredit seperti modal saham bernilai negatif. Kosongkan akun untuk laba tahun-tahun sebelumnya.
* **Compare with Earlier Method** pada run yang sudah dieksekusi mengulanginya dengan satu kurs historis untuk setiap saldo, lalu menampilkan ekuitas dan goodwill berdampingan. Salinannya tidak dapat dikunci.
* Memposting penyesuaian manual mengembalikan run ke draf. Eksekusi lagi sebelum menguncinya.

<a id="who-reads-consolidation"></a>
### Siapa yang dapat membaca konsolidasi

* Pengguna menemukan grup konsolidasi, run, penyesuaian, dan laporannya hanya bila memiliki akses ke **semua** perusahaan dalam grup. Untuk membaca, perusahaan yang sedang diaktifkan tidak berpengaruh. Untuk mengeksekusi, menyesuaikan, dan mengunci, semuanya harus diaktifkan.
* Run menyimpan daftar **Companies** saat dieksekusi. Perusahaan yang kemudian keluar dari grup tidak membuka run lama bagi pengguna lain.
* Setelah peningkatan ke versi ini, run lama menampilkan **Companies to Confirm** dan hanya ditemukan oleh administrator akuntansi yang memiliki akses ke semua perusahaan. Buka run tersebut, hapus perusahaan yang saat itu bukan bagian grup, lalu simpan. Perusahaan yang angkanya ada di run tidak dapat dihapus.

<a id="review-consolidated-statements"></a>
## Meninjau Laporan Konsolidasian dan Matriks IC

Buka **Accounting → More → Consolidation** untuk melihat hasil pelaporan grup:

* **Consolidated Balance Sheet**: Menyajikan posisi keuangan grup setelah penjabaran kurs, eliminasi antarperusahaan, dan alokasi NCI.
* **Consolidated Profit & Loss**: Menyajikan pendapatan, beban, dan laba bersih grup yang dapat diatribusikan ke induk maupun kepentingan nonpengendali.
* **IC Reconciliation Matrix**: Membandingkan pasangan saldo antarperusahaan di antara setiap anak usaha agar tim keuangan dapat menemukan dan menyelesaikan selisih sebelum tutup buku grup.

![Consolidated Profit & Loss menggabungkan pendapatan, beban, dan laba bersih seluruh entitas yang dikonsolidasikan.](../../../assets/user-manual/accounting/consolidated-pnl.webp)

<a id="troubleshooting"></a>
## Mengatasi Kendala Laporan Konsolidasi

* **Laporan Menampilkan "No data for these filters"**: Periksa filter **Period** di bagian atas **Consolidated Balance Sheet** atau **IC Reconciliation Matrix**—bila bawaannya adalah **Today**, ubah ke **This year** atau rentang tanggal yang mencakup **Consolidation Run** Anda.
* **Selisih Antarperusahaan pada Matriks IC**: Buka **IC Reconciliation Matrix**, identifikasi pasangan entitas yang tidak cocok, periksa apakah salah satu anak perusahaan masih memiliki faktur/tagihan berstatus Draft, posting dokumen tersebut, lalu jalankan ulang konsolidasi.
* **Akun Lokal Belum Dipetakan**: Jika anak perusahaan memposting transaksi ke akun lokal baru, petakan akun tersebut ke baris **Group FS Chart** di dalam Consolidation Group sebelum menjalankan ulang konsolidasi periode.
