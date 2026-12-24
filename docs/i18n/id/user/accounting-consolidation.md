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
source_hash: "083aed16cd84ae46e534bedd9f43baa71e12cbba16834c71db949ff1a9bc362d"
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
* Jika grup mengizinkan **Fallback to Spot Rate**, kurs historis yang tidak ada diganti kurs spot hari itu, dan **Warnings** pada run menyebutkannya. Kurs rata-rata tahun sebelumnya yang tidak ada menghentikan run.
* Untuk ekuitas dari sebelum kurs pertama yang diketahui, tambahkan baris pada tab **Fixed Group Amounts** di grup: perusahaan, akun, hari terakhir yang dicakup, dan nilainya dalam mata uang grup. Kredit seperti modal saham bernilai negatif. Kosongkan akun untuk laba tahun-tahun sebelumnya.
* **Compare with Earlier Method** pada run yang sudah dieksekusi mengulanginya dengan satu kurs historis untuk setiap saldo, lalu menampilkan ekuitas dan goodwill berdampingan. Salinannya tidak dapat dikunci dan tidak memakai tanggal akuisisi.
* Memposting penyesuaian manual mengembalikan run ke draf. Eksekusi lagi sebelum menguncinya.

<a id="acquisition-date"></a>
### Perusahaan yang dibeli grup

Perusahaan yang didirikan grup tidak memerlukan tanggal akuisisi: modal sahamnya dieliminasi terhadap investasi. Perusahaan yang dibeli dari pihak lain sudah memiliki cadangan dan laba. Keduanya bagian dari harga beli, bukan laba ditahan grup.

1. Pada tab **Entities**, buka perusahaan tersebut dan isi **Acquisition Date** dengan hari pertamanya di dalam grup. Metodenya harus *Full Consolidation*.
2. Posting investasi di perusahaan induk pada akun investasi, dengan perusahaan itu sebagai mitra dagang (trading partner). Setoran modal berikutnya juga dicatat di sana.
3. Eksekusi run, lalu buka tab **Acquisitions**: investasi, ekuitas saat akuisisi, setoran modal berikutnya, dan goodwill.

Contoh: induk membayar 1.000 untuk 80% perusahaan dengan modal saham 500 dan laba ditahan 400. Bagian grup atas ekuitas itu 720, sehingga goodwill 280.

* Laba dari sebelum tanggal akuisisi pindah dari laba grup ke ekuitas saat akuisisi. Penjualan ke perusahaan itu sebelum tanggal tersebut dihitung sebagai penjualan ke pihak ketiga. Periode yang berakhir sebelum tanggal itu tidak memuat perusahaan tersebut.
* Untuk perusahaan dengan mata uang lain, ekuitas saat akuisisi memakai kurs **Historical** pada tanggal akuisisi, juga untuk entri yang lebih lama. Goodwill disimpan dalam mata uang perusahaan itu dan memakai kurs penutupan setiap periode; perubahannya masuk ke **CTA**.
* Jika pembukuan lama tidak ada di ERPForAll, masukkan ekuitasnya pada tab **Fixed Group Amounts**, satu baris untuk setiap akun ekuitas, dengan hari sebelum akuisisi sebagai hari terakhir yang dicakup. Entri pada akun laba tahun berjalan dihitung sebagai laba, jadi kosongkan akunnya untuk itu.
* Run pertama yang **dikunci** menetapkan goodwill. Perubahan investasi sesudahnya yang bukan setoran modal masuk ke laba ditahan, disertai peringatan pada run.
* Harga di bawah bagian grup atas aset neto tetap menjadi cadangan, disertai peringatan. Akuntan memutuskan apakah itu penghasilan.
* Pembelian **Under Common Control** (entitas sepengendali) tidak menghasilkan goodwill. Run menolaknya sampai akun untuk selisihnya diputuskan.
* Jangan memposting jurnal penutup akhir tahun pada tahun akuisisi: run menolaknya, karena jurnal itu mencampur laba sebelum dan sesudah tanggal akuisisi. ERPForAll membawa laba tahun lalu ke tahun berikutnya tanpa jurnal penutup.
* Penyesuaian nilai wajar, pembelian bertahap, penurunan nilai, dan penjualan perusahaan tidak dihitung. Masukkan sebagai penyesuaian manual. Jika sebelumnya Anda mengoreksi cadangan perusahaan yang dibeli dengan penyesuaian manual, hapus penyesuaian itu saat mengisi tanggalnya.
* **Compare without Acquisition Dates** mengulangi run yang sudah dieksekusi seolah-olah grup mendirikan semua perusahaan, lalu menampilkan ekuitas, goodwill, dan laba berdampingan. Gunakan untuk memutuskan apakah angka yang sudah terbit perlu dikoreksi. Run yang dikunci tidak pernah berubah.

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
