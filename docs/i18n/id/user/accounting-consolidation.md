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
source_hash: "456ab2f29d1e9b6979e56664a4f1041a506f65defaded650d5d24de8dc253ff8"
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
2. Pastikan seluruh entitas anak telah terdaftar pada **Settings → Users & Companies → Companies** dan akun pengguna Anda memiliki izin akses ke induk serta anak perusahaan tersebut. Hanya pengguna yang mengaktifkan seluruh perusahaan grup di pemilih perusahaan yang dapat melihat proses, penyesuaian dan laporan konsolidasinya. Proses yang sudah dijalankan juga memerlukan akses ke perusahaan yang angkanya tersimpan di dalamnya, termasuk yang sudah keluar dari grup.
3. Untuk anak perusahaan bermata uang asing, pelihara kurs di **Settings → Reference Data → Currencies**. Kurs berlaku sejak tanggalnya sampai ada kurs baru. Kurs yang ditambahkan belakangan tidak mengubah nilai sebelumnya.
   * **Closing** memerlukan satu kurs pada akhir setiap periode.
   * **Monthly Average** memerlukan satu kurs per bulan dengan tanggal pada bulan itu.
   * **Historical** memerlukan satu kurs per setoran modal bertanggal sama dengan setorannya.

<a id="configure-consolidation-group"></a>
## Mengatur Grup Konsolidasi dan Group FS Chart

1. Buka **Accounting → More → Consolidation → Consolidation Groups** lalu klik **New** (atau tinjau grup yang sudah ada).
2. Lengkapi header grup:
   * **Group Name & Code**: Nama dan kode grup pelaporan (misalnya `Holding Consolidated Group`).
   * **Reporting Currency**: Mata uang penyajian laporan konsolidasian.
   * **IC Variance Tolerance** menentukan batas selisih antara dua perusahaan agar hasil konsolidasi dapat dikunci. Nilai bawaannya 0.
3. Pada tab **Entities**, tambahkan entitas induk dan setiap anak perusahaan lengkap dengan:
   * **Consolidation Method**: *Full Consolidation* (entitas terkendali), *Proportional*, atau *Equity Method*. Pada metode proporsional, hanya bagian grup dari faktur timbal balik yang dieliminasi. Bagian pemilik lain tetap menjadi piutang, utang, pendapatan dan biaya. Saldo dengan entitas asosiasi yang memakai metode ekuitas tetap utuh seperti saldo pihak luar.
   * Centang **Parent Entity** pada perusahaan induk. Grup dengan beberapa perusahaan harus memiliki tepat satu induk. Jika tidak ada induk, pilih perusahaan utama.
   * Di **Investment in Subsidiary Account**, tentukan akun yang mencatat nilai pembelian perusahaan lain dalam grup. Pilih perusahaan yang dibeli sebagai mitra jurnal investasi agar modal sahamnya dieliminasi dan selisihnya menjadi goodwill. Anak perusahaan yang dimiliki penuh juga bisa memiliki perusahaan lain. Untuk kepemilikan sebagian, posting penyesuaian.
   * **Ownership Percentage**: Persentase kepemilikan yang otomatis digunakan untuk menghitung **Kepentingan Nonpengendali (NCI)** bila kepemilikan di bawah 100%.
   * Cabang ikut dihitung bersama entitasnya sehingga tidak perlu ditambahkan. Pengguna yang menjalankan konsolidasi perlu akses ke cabang. Faktur antara perusahaan dan cabangnya sendiri tetap dihitung. Jika ada faktur demikian, tambahkan cabang sebagai entitas tersendiri dengan metode dan persentase induknya agar faktur tersebut dieliminasi.
4. Sistem mengenali transaksi antarperusahaan dari mitranya. Kontak perusahaan anggota grup, orang atau alamat di bawahnya dihitung sebagai mitra antarperusahaan. Untuk kontak lain yang mewakili anggota grup, isi **Trading Partner Company** di tab **Invoicing** pada kontak.
5. Klik **Bootstrap Group FS Chart** untuk membuat struktur laporan keuangan grup standar (aset, liabilitas, ekuitas, pendapatan, beban, CTA dan NCI). Petakan akun lokal tiap entitas ke baris laporan grup yang sesuai.

<a id="run-consolidation"></a>
## Menjalankan Konsolidasi Periode

1. Buka **Accounting → More → Consolidation → Consolidation Runs** lalu klik **New**.
2. Pilih **Consolidation Group**, tentukan **Period** (tanggal awal dan akhir), serta deskripsi run (misalnya `Holding consolidation Jan–Nov 2026`).
3. Jalankan perhitungan konsolidasi. ERPForAll secara otomatis memproses:
   * Penjabaran mata uang memakai kurs penutupan untuk akun neraca anak perusahaan asing, kurs rata-rata bulanan untuk laba rugi dan kurs historis tanggal posting untuk ekuitas historis. Selisih otomatis masuk ke **Cumulative Translation Adjustment (CTA)**.
     Laba tahun lalu tetap memakai kurs rata-rata bulannya sehingga saldo laba awal sama dengan laba yang ditampilkan pada tahun tersebut. Bulan tanpa kurs rata-rata memakai kurs terdekat. Untuk tahun sebelumnya, sistem memakai kurs historis. **Check Before Locking** menunjukkan bulan yang terdampak dalam periode ini.
   * Eliminasi antarperusahaan (IC) mencocokkan lalu mengeliminasi piutang, utang, pendapatan, beban dan investasi antaranggota grup. Untuk pinjaman, utang dividen dan uang muka, lihat [Mengatasi kendala](#troubleshooting).
   * **Kepentingan Nonpengendali (NCI)**: Memisahkan porsi minoritas atas laba bersih dan ekuitas anak perusahaan sesuai persentase kepemilikan.
   * **Verifikasi Keseimbangan Otomatis**: Memastikan **Total Aset Konsolidasian = Total Liabilitas & Ekuitas Konsolidasian** (`Diff $0.00`).
4. Periksa total, hasil verifikasi dan **Consolidation Ledger**.
5. Selesaikan hal-hal yang tercantum pada **Check Before Locking**. Investasi dan modal saham yang tidak dieliminasi hanya wajar bagi grup tanpa induk. Saat dua perusahaan membukukan transaksi yang sama secara berbeda, konsolidasi tetap selesai dan menampilkan selisihnya. Hasilnya belum dapat dikunci jika selisih melebihi **IC Variance Tolerance**.
   * Jika ada faktur atau tagihan yang belum tercatat, posting dokumen tersebut lalu jalankan ulang konsolidasi.
   * Jika pembeli mencatat persediaan atau aset tetap, atau anak perusahaan membayar dividen kepada induk, buka tab **Top-Side Manual Adjustments**. Posting penyesuaian dengan mendebit **Intercompany Elimination Variance** sebesar harga internal atau dividen, lalu jalankan ulang konsolidasi. Pilih kredit sesuai transaksi.
     * Untuk barang yang dijual kembali oleh pembeli, kredit **Cost of Revenue** sebesar harga internal.
     * Untuk barang yang masih tersimpan atau digunakan sebagai aset tetap, kredit **Cost of Revenue** sebesar biaya penjual, lalu kredit pos aset sebesar laba penjual saja. Misalnya barang seharga 80 dijual internal seharga 100. Debit 100, kredit **Cost of Revenue** 80 dan **Other Current Assets & Inventory** 20. Persediaan grup menjadi 80.
     * Untuk dividen, kredit **Retained Earnings & Reserves**.
   Beberapa nilai lain juga memerlukan penyesuaian manual.
     * Sistem tidak membaca jurnal entitas asosiasi dengan **Equity Method**. Debit **Investment in Subsidiaries** dan kredit **Other Income** sebesar porsi laba grup.
     * Untuk perusahaan yang dibeli pada tahun berjalan atau memiliki laba dari tahun sebelumnya, sistem menghitung seluruh periode dan membandingkan investasi hanya dengan modal saham. Debit **Retained Earnings & Reserves** sebesar laba tahun lalu. Debit pos pendapatan dan biaya sebesar laba bersih sebelum akuisisi. Kredit **Goodwill on Consolidation**.
     * Jika persentase kepemilikan berubah pada tahun berjalan, sistem memakai persentase terkini sepanjang periode. Pindahkan selisih antara **Retained Earnings & Reserves** dan **Non-Controlling Interest (Equity)**.
   Penyesuaian tersebut juga berlaku pada proses berikutnya. Klik **Carry Forward Adjustments** untuk menyalin penyesuaian terposting dari konsolidasi terkunci terakhir sebagai draf. Jika periode sebelumnya berakhir sebelum periode baru dimulai, laba ruginya pindah ke **Retained Earnings & Reserves**. Periksa draf, hapus yang tidak berlaku lalu posting sisanya.
   Untuk membatalkan penyesuaian terposting, posting jurnal pembalik. Hasil konsolidasi tidak dapat dikunci selama saldo **Intercompany Elimination Variance** masih melebihi toleransi.
6. Kunci hasil setelah audit. Posting penyesuaian, perubahan grup atau periode, serta perubahan konfigurasi grup mengembalikan hasil ke **Draft** sehingga perlu dijalankan ulang. Perubahan konfigurasi seperti mata uang, jenis kurs, entitas, pemetaan akun atau peran pos grup berlaku pada semua proses grup yang belum terkunci. Laporan menampilkan hasilnya kembali setelah konsolidasi dijalankan ulang. Perubahan jurnal dan kurs setelahnya tidak mengembalikan hasil ke draf. Jalankan ulang sendiri.
   Hasil terkunci mempertahankan angka, mata uang serta bagian laporan. Mata uang grup dengan hasil terkunci serta bagian dan peran setiap pos tidak dapat diubah. Untuk mata uang pelaporan lain, buat grup baru. Untuk bagian lain, buat pos baru lalu petakan akun ke sana.

![Consolidation Run merangkum Total Aset, Liabilitas & Ekuitas, Laba Bersih grup, verifikasi saldo (selisih $0.00), dan entri buku besar konsolidasi.](../../../assets/user-manual/accounting/consolidation-run.webp)

<a id="review-consolidated-statements"></a>
## Meninjau Laporan Konsolidasian dan Matriks IC

Buka **Accounting → More → Consolidation**. Baris pertama setiap laporan menyebut proses konsolidasi beserta grup, periode dan statusnya. Jika beberapa proses memenuhi periode pilihan, laporan mengutamakan tanggal akhir paling baru, lalu durasi terpanjang, kemudian status terkunci sebelum status dalam peninjauan. Jika dua grup mencakup perusahaan yang persis sama, sistem memilih satu hasil dari keduanya. Jika setara, hasil terbaru yang tampil.

* **Consolidated Balance Sheet**: Menyajikan posisi keuangan grup setelah penjabaran kurs, eliminasi antarperusahaan, dan alokasi NCI.
* **Consolidated Profit & Loss**: Menyajikan pendapatan, beban, dan laba bersih grup yang dapat diatribusikan ke induk maupun kepentingan nonpengendali.
* **IC Reconciliation Matrix**: Membandingkan pasangan saldo antarperusahaan di antara setiap anak usaha agar tim keuangan dapat menemukan dan menyelesaikan selisih sebelum tutup buku grup.

![Consolidated Profit & Loss menggabungkan pendapatan, beban, dan laba bersih seluruh entitas yang dikonsolidasikan.](../../../assets/user-manual/accounting/consolidated-pnl.webp)

<a id="troubleshooting"></a>
## Mengatasi Kendala Laporan Konsolidasi

* Pesan **"No data for these filters"** berarti tidak ada hasil konsolidasi yang sudah dijalankan atau dikunci sesuai filter. **Consolidated Profit & Loss** memerlukan hasil yang seluruh rentangnya berada di dalam **Period** pilihan. **Consolidated Balance Sheet** dan **IC Reconciliation Matrix** memerlukan tanggal akhir dalam bulan, kuartal atau tahun yang dipilih. Untuk satu tanggal, gunakan hasil yang berakhir pada tahun kalender yang sama sampai tanggal tersebut. Pilih semua perusahaan grup pada filter perusahaan.
* Bila beberapa grup memiliki hasil untuk periode yang sama, laporan menampilkan satu grup. Pilih perusahaan milik grup tujuan pada filter.
* Jika **IC Reconciliation Matrix** menunjukkan selisih, cari dua entitas dengan pasangan piutang dan utang atau pendapatan dan beban yang berbeda. Periksa faktur atau tagihan yang masih berupa draf, posting lalu jalankan ulang konsolidasi. Matriks menampilkan setiap selisih sejak proses selesai. Sistem memeriksa toleransi saat penguncian.
* Jika pinjaman atau dividen antarperusahaan belum dieliminasi, periksa **Check Before Locking**. Hanya akun bertipe *Receivable*, *Payable*, pendapatan dan beban yang otomatis dicocokkan. Sistem menunjukkan utang kepada anggota grup pada akun liabilitas lain. Gunakan akun khusus untuk saldo tersebut. Di **Entity Account Mappings**, petakan akun debitur ke **Intercompany Payables** dan akun kreditur ke **Intercompany Receivables**. Jalankan ulang konsolidasi agar pasangan tersebut muncul di matriks.
* **Akun Lokal Belum Dipetakan**: Jika anak perusahaan memposting transaksi ke akun lokal baru, petakan akun tersebut ke baris **Group FS Chart** di dalam Consolidation Group sebelum menjalankan ulang konsolidasi periode.
* Jika anak perusahaan memiliki beberapa akun ekuitas, bedakan modal saham yang dieliminasi terhadap investasi dari saldo laba yang tetap ada. Tipe akun *Equity* tidak membedakan keduanya. **Auto-Map Entity Accounts** melewati akun ini. Saat diminta, petakan secara manual ke **Share Capital** atau **Retained Earnings & Reserves** pada tab **Entity Account Mappings**. Grup dari versi lama mungkin memetakan semua akun ke **Share Capital** sehingga goodwill terlalu rendah. Periksa daftar akun modal saham di **Check Before Locking** lalu koreksi pemetaannya.
