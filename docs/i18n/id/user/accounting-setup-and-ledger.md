---
schema: 1
id: user/accounting-setup-and-ledger
title: "Pengaturan Akuntansi, Bagan Akun, dan Entri Jurnal Manual"
description: "Menavigasi dasbor Akuntansi, mengatur Bagan Akun, jurnal, pajak, posisi fiskal, termin pembayaran, periode fiskal, serta memposting atau membalik entri jurnal manual."
audience: "functional"
kind: "task"
module: "account"
version: "next"
lang: "id"
source_hash: "b7337866e80cd212a43cfb07b1222f63ddbdf6f3d2574717caaf8fbca55c9f1a"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Pengaturan Akuntansi, Bagan Akun, dan Entri Jurnal Manual

Aplikasi **Accounting** dibangun di atas buku besar pencatatan ganda berbasis jurnal. Sebelum menerbitkan faktur atau menutup periode, pastikan Bagan Akun, jurnal, pajak, termin pembayaran, dan periode fiskal sudah tertata agar setiap transaksi operasional terposting ke akun yang tepat.

![Dasbor Akuntansi mengelompokkan pekerjaan harian berdasarkan jurnal—Customer Invoices, Vendor Bills, Bank, dan Cash—lengkap dengan tombol aksi cepat.](../../../assets/user-manual/accounting/dashboard.webp)

<a id="before-starting"></a>
## Prasyarat dan Peran Akuntansi

Tetapkan peran akuntansi pada **Settings → Users & Companies → Users**:

* **Read-only (`Accounting Read-Only`)**: Melihat entri jurnal, faktur, tagihan, dan laporan keuangan tanpa dapat mengubah data akuntansi.
* **Billing / Invoicing User**: Menyusun dan memposting faktur pelanggan, tagihan pemasok, serta pembayaran.
* **Accountant / Administrator**: Mengatur Bagan Akun, jurnal, pajak, posisi fiskal, controlling, anggaran, aset tetap, dan konsolidasi grup.

<a id="activate-the-chart"></a>
## Membuka pembukuan perusahaan baru

Pengguna yang memiliki peran **Settings Administration** sekaligus administrator akuntansi melakukan langkah ini sekali untuk setiap perusahaan.

1. Buka **Accounting → More → Configuration → Settings → Configure company accounting**. Periksa perusahaan pada formulir lalu isi **Fiscal country**.
2. Pilih **Chart of Accounts Package** dan klik **Activate Chart of Accounts**. ERPForAll membuat akun, kelompok pajak pertama serta satu jurnal untuk masing-masing jenis penjualan, pembelian, bank, kas dan jurnal umum. Sistem mengisi akun pendapatan dan beban bawaan, jurnal selisih kurs serta akun bawaan lain yang masih kosong.
3. Buat pajak yang dikenakan perusahaan seperti PPN melalui **Taxes**. Aktivasi tidak membuat pajak. Pilih pajak penjualan dan pembelian bawaan di formulir yang sama.
4. Jika tahun buku tidak berakhir pada 31 Desember, atur hari dan bulan terakhirnya di **Accounting → More → Configuration → Settings**. Posting faktur pertama. Sistem membuat periode fiskal setiap entri saat diposting.

Anda bisa mengulangi aktivasi untuk melengkapi bagian yang masih kosong. Sebelum entri pertama diposting, Anda juga bisa mengganti paket lalu mengaktifkannya kembali. Kode dan nama akun mengikuti paket baru, demikian pula jurnal, pengaturan dan draf. Akun yang sudah Anda ubah namanya atau yang jenisnya berbeda dari paket tetap memakai kode dan nama semula. Jika Anda memilih akun piutang atau utang berdasarkan kode di pengaturan akuntansi, masukkan kode baru. Perusahaan yang mengimpor akun sendiri tetap memakai akun piutang dan utangnya. Aktivasi membiarkan akun arsip atau akun berbeda jenis tetap seperti semula dan tidak memakainya sebagai bawaan. Cabang memakai bagan akun dan jurnal perusahaan induk.

Jika faktur ditolak karena terdapat beberapa akun piutang atau utang, arsipkan akun yang tidak digunakan di Chart of Accounts.

<a id="chart-of-accounts"></a>
## Bagan Akun (Chart of Accounts) dan Tag Akun

1. Buka **Accounting → More → Configuration → Chart of Accounts**.
2. Tinjau daftar akun berdasarkan **Code**, **Account Name**, **Type** (Aset, Liabilitas, Ekuitas, Pendapatan, Beban, Off-Balance), dan **Allow Reconciliation**.
3. Aktifkan **Allow Reconciliation** pada akun piutang, utang, serta akun kliring pembayaran/penerimaan agar pembayaran dan nota kredit dapat direkonsiliasi terhadap item terbuka.
4. Klik **New** untuk menambah akun baru, tentukan kode, tipe akun, mata uang (opsional), serta **Account Tags** untuk klasifikasi pajak atau arus kas.

Bagan akun baru mencakup **Retained Earnings** (302000) atau **Laba Ditahan** (321000). Perusahaan yang sudah berjalan dapat mempertahankan akun sendiri atau membuat akun ekuitas terpisah untuk laba ditahan. Untuk menambahkan akun templat yang belum ada setelah pemutakhiran, aktifkan kembali templat yang sama di perusahaan pemilik bagan akun. Cabang menggunakan akun tersebut bersama. Untuk konsolidasi, petakan modal saham dan laba ditahan secara terpisah.

![Bagan Akun mendefinisikan setiap akun buku besar, klasifikasi tipe akun, serta pengaturan rekonsiliasi.](../../../assets/user-manual/accounting/chart-of-accounts.webp)

<a id="journals-and-taxes"></a>
## Jurnal, Pajak, Posisi Fiskal, dan Termin Pembayaran

Atur kaidah pencatatan harian pada **Accounting → More → Configuration**:

* **Journals**: Kelola jurnal terpisah untuk **Sales** (Faktur Pelanggan), **Purchases** (Tagihan Pemasok), **Bank**, **Cash**, dan **Miscellaneous** (akrual manual, penyusutan, penutupan buku). Setiap jurnal menentukan akun debit/kredit bawaan, prefiks nomor urut, dan opsi nomor nota kredit terpisah.
* **Taxes & Tax Groups**: Definisikan pajak penjualan dan pembelian (persentase atau nominal tetap, inklusif atau eksklusif harga) beserta akun pajaknya. Jika tarif berubah, buka pajak lalu klik **Duplicate**. Beri nama baru, isi **Amount** lalu nonaktifkan **Active** pada pajak lama. Pesanan, draf dan faktur yang sudah memakai pajak lama tetap memakainya, termasuk pada nota kredit terkait. Sistem menolak perubahan tarif pajak yang sudah digunakan pada entri terposting.
* **Fiscal Positions**: Petakan pajak dan akun domestik otomatis menjadi ekspor, bebas pajak, atau pajak khusus sesuai posisi fiskal maupun negara mitra.
* **Payment Terms**: Atur jadwal jatuh tempo seperti *Immediate Payment*, *15 Days*, *30 Days*, *End of Following Month*, atau termin bertahap (misalnya 30% di muka dan 70% dalam 30 hari).

<a id="review-tax-substitutions"></a>
### Periksa pemetaan pajak

Buka **Tax Mapping** pada posisi fiskal. Pilih **Tax Source** dan **Tax Destination** dari perusahaan yang sama. Keduanya harus sama-sama pajak penjualan atau sama-sama pajak pembelian. Untuk menerapkan pajak kedua, tambahkan baris dengan pajak sumber yang sama. Untuk menghapus pajak, gunakan satu baris saja dan kosongkan tujuannya. Periksa **Tax Mapping Summary** sebelum menggunakan posisi fiskal. **Available Taxes** menentukan pajak yang bisa dipilih untuk posisi tersebut.

Pilih pelanggan atau pemasok sebelum menambahkan produk. Saat mengusulkan pajak produk, pesanan pembelian dan faktur mengikuti posisi fiskal mitra. Sistem mempertahankan pilihan pajak manual, termasuk pilihan yang sengaja dikosongkan. Jika mitra berubah, periksa kembali pajak pada baris yang sudah ada.

<a id="fiscal-periods-and-locks"></a>
## Periode Fiskal dan Tanggal Kunci (Lock Dates)

1. Buka **Accounting → More → Configuration → Fiscal Periods** untuk memeriksa periode akuntansi terbuka pada tahun buku berjalan.
2. Setelah tutup buku bulanan atau tahunan selesai, buka **Accounting → More → Configuration → Settings → Configure company accounting** dan isi **Global Lock Date** dengan hari terakhir bulan yang selesai. ERPForAll menutup periode sampai tanggal itu, sehingga posting mundur tidak mengubah laporan keuangan final. **Sales**, **Purchase**, dan **Tax Lock Date** hanya mengunci entrinya masing-masing. Setelah disimpan, **Drafts in Closed Months** dan **Bank Lines in Closed Months** di bagian atas formulir menghitung pekerjaan yang masih terbuka sampai tanggal itu di perusahaan dan cabangnya. Jika harus diselesaikan pada bulan tersebut, pilih **Global Lock Date** lebih awal, lakukan posting atau rekonsiliasi lalu kunci kembali.
3. Hanya pengguna dengan peran **Settings Administration** yang dapat mengubah tanggal kunci. Pilih **Global Lock Date** yang lebih awal untuk membuka kembali periode sesudahnya. Form ini menampilkan **Hard Lock Date** tetapi tidak dapat mengubahnya, karena tanggal itu permanen. Tipe akun yang memiliki baris jurnal terposting dalam periode tertutup tidak dapat diubah. Untuk mereklasifikasi saldo, buat akun baru dan posting jurnal pada periode terbuka.
4. Saat Anda memposting entri bertanggal di bulan terkunci, ERPForAll memindahkannya ke bulan terbuka pertama. **Hard Lock Date** menolaknya sampai Anda memilih tanggal yang lebih baru. Entri yang tanggalnya ditentukan ERPForAll (jadwal, penggajian, biaya karyawan, transaksi bank, dan point of sale) tetap pindah ke bulan terbuka pertama. Pembayaran tetap mencatat tanggal perpindahan dana dan menampilkan tanggal jurnal pada **Accounting Date**.

Sebelum mengunci tahun buku, manajer akuntansi dapat memindahkan laba dengan menandai entri jurnal **Miscellaneous** tanpa pajak sebagai **Closing Entry**. Gunakan tanggal akhir tahun buku dan jurnal resmi. Imbangi seluruh saldo tahun berjalan pada setiap akun pendapatan atau beban yang dipilih dengan laba ditahan. Posting jurnal penutup satu per satu. **Profit and Loss** dan **Executive Summary** tetap menampilkan hasil operasi. **Balance Sheet** menampilkan pemindahan ke ekuitas. Pembalikan jurnal penutup mempertahankan klasifikasi yang sama dan harus mengimbangi setiap baris asal secara tepat.

Entri lama mempertahankan klasifikasinya setelah pembaruan sistem. Sebelum membandingkan beberapa tahun, tinjau pemindahan terdahulu dan filter laporan yang disesuaikan. Neraca tetap memisahkan laba yang belum dialokasikan menurut tahun buku meski belum ada pemindahan.

<a id="currency-revaluation"></a>
## Revaluasi Kurs Akhir Periode

Saldo terbuka dalam mata uang asing dicatat pada kurs saat dibukukan. Revaluasi kurs menyajikannya kembali pada kurs penutupan akhir periode, lalu membalik jurnalnya pada hari terbuka pertama sesudahnya.

Sebelum menjalankannya pertama kali, buka **Settings → Users & Companies → Companies → Accounting**. Isi **Exchange difference journal**, akun **Unrealised exchange gain** dan **loss**, serta akun **Revaluation** untuk piutang, utang, dan bank.

1. Di **Settings → Reference Data → Currencies**, masukkan kurs penutupan dengan jenis kurs **Closing**, bertanggal pada atau sebelum akhir periode.
2. Buka **Accounting → More → Accounting → Currency Revaluations**, klik **New**, lalu pilih akhir periode.
3. Klik **Compute Balances**. Daftar menampilkan saldo valas, nilai buku, kurs penutupan, dan selisih setiap saldo. Belum ada jurnal yang diposting.
4. Tinjau setiap **Unmatched Payment**. Pembayaran ini mungkin uang muka, yang tidak direvaluasi, sehingga tidak ikut dihitung. Aktifkan **Revalue** hanya jika pembayaran itu melunasi barang atau jasa yang sudah diserahkan.
5. Klik **Post**. Jurnal bertanggal akhir periode dan pembaliknya bertanggal hari terbuka pertama sesudahnya.

Run bertanda **Out of Date** tidak lagi cocok dengan pembukuan, misalnya setelah ada pembayaran bertanggal mundur. Klik **Cancel Revaluation**, lalu posting run baru. Akun lain, seperti pinjaman valas, ikut serta jika Anda mengisi **Revaluation Account** pada akun tersebut.

<a id="manual-journal-entries"></a>
## Memposting dan Membalik Entri Jurnal Manual

Gunakan entri jurnal manual untuk akrual gaji, biaya dibayar di muka, penyesuaian, atau reklasifikasi antar akun:

1. Buka **Accounting → More → Accounting → Journal Entries** lalu klik **New**.
2. Lengkapi header: **Accounting Date**, **Journal** (umumnya *Miscellaneous Operations*), **Company**, dan **Reference** yang jelas (misalnya memo akrual sewa bulanan).
3. Pada tab **Journal Items**, klik **Add a line** untuk setiap sisi debit dan kredit:
   * Pilih **Account**, **Partner** (opsional), **Label**, serta nominal **Debit** atau **Credit** (serta **Analytic Distribution** bila Controlling aktif).
   * Untuk nominal PPN seperti PPN impor yang dibayar di bea cukai, pilih pajak di **Tax Line** pada baris terkait agar masuk ke **Tax Report**. Entri jurnal tidak menghitung pajak otomatis.
   * Pastikan total Debit sama dengan total Kredit agar jurnal seimbang.
4. Klik **Save**, tinjau baris jurnal, lalu klik **Post**. ERPForAll memberikan nomor urut final (misalnya `GEN/2026/11/0003`) dan mengunci entri dari penyuntingan langsung.
5. Untuk mengoreksi jurnal manual yang sudah diposting atau membalik akrual pada periode berikutnya, klik **Reverse Entry**, masukkan tanggal dan alasan lalu klik **Reverse**. Sistem memposting pembalikan tertaut (misalnya `GEN/2026/11/0004`) dengan jejak audit lengkap dan mencocokkan baris piutang atau utang terbuka dari kedua jurnal. Jurnal menampilkan pembalikannya di **Reversed By** dan tidak dapat dibalik lagi. Untuk koreksi sebagian, posting hanya bagian itu dalam jurnal baru. Batalkan penyusutan, pelepasan aset atau penyelesaian CIP melalui [aset atau dokumen penyelesaiannya](accounting-controlling-budgets-assets.md#fixed-assets-and-cip).

![Entri jurnal manual yang sudah diposting menampilkan baris debit dan kredit seimbang, nomor urut, dan tombol Reverse Entry.](../../../assets/user-manual/accounting/posted-journal-entry.webp)

<a id="troubleshooting"></a>
## Mengatasi Masalah Pengaturan Umum

* **Jurnal Gagal Diposting (Tidak Seimbang)**: Pastikan jumlah seluruh baris Debit persis sama dengan jumlah baris Kredit sesuai presisi mata uang sebelum mengklik **Post**.
* **Field Header Wajib Belum Terisi**: Pastikan **Journal**, **Date**, dan **Company** telah terisi sebelum memposting entri manual baru.
* **Galat Periode Terkunci**: Jika ERPForAll menolak posting pada tanggal lampau, pindahkan **Accounting Date** ke periode terbuka atau minta pengguna dengan peran **Settings Administration** meninjau tanggal kunci.
