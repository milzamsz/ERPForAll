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
source_hash: "aac732889e1f752f62835ec2a9b0077552ef3c2a47d9d6749bacc2b1122cc6fc"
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
* **Accountant / Administrator**: Mengatur Bagan Akun, jurnal, pajak, posisi fiskal, periode fiskal, tanggal kunci, controlling, anggaran, aset tetap, dan konsolidasi grup.

<a id="chart-of-accounts"></a>
## Bagan Akun (Chart of Accounts) dan Tag Akun

1. Buka **Accounting → More → Configuration → Chart of Accounts**.
2. Tinjau daftar akun berdasarkan **Code**, **Account Name**, **Type** (Aset, Liabilitas, Ekuitas, Pendapatan, Beban, Off-Balance), dan **Allow Reconciliation**.
3. Aktifkan **Allow Reconciliation** pada akun piutang, utang, serta akun kliring pembayaran/penerimaan agar pembayaran dan nota kredit dapat direkonsiliasi terhadap item terbuka.
4. Klik **New** untuk menambah akun baru, tentukan kode, tipe akun, mata uang (opsional), serta **Account Tags** untuk klasifikasi pajak atau arus kas.

![Bagan Akun mendefinisikan setiap akun buku besar, klasifikasi tipe akun, serta pengaturan rekonsiliasi.](../../../assets/user-manual/accounting/chart-of-accounts.webp)

<a id="journals-and-taxes"></a>
## Jurnal, Pajak, Posisi Fiskal, dan Termin Pembayaran

Atur kaidah pencatatan harian pada **Accounting → More → Configuration**:

* **Journals**: Kelola jurnal terpisah untuk **Sales** (Faktur Pelanggan), **Purchases** (Tagihan Pemasok), **Bank**, **Cash**, dan **Miscellaneous** (akrual manual, penyusutan, penutupan buku). Setiap jurnal menentukan akun debit/kredit bawaan, prefiks nomor urut, dan opsi nomor nota kredit terpisah.
* **Taxes & Tax Groups**: Definisikan pajak penjualan dan pembelian (persentase atau nominal tetap, inklusif atau eksklusif harga) beserta akun pajaknya.
* **Fiscal Positions**: Petakan pajak dan akun domestik otomatis menjadi ekspor, bebas pajak, atau pajak khusus sesuai posisi fiskal maupun negara mitra.
* **Payment Terms**: Atur jadwal jatuh tempo seperti *Immediate Payment*, *15 Days*, *30 Days*, *End of Following Month*, atau termin bertahap (misalnya 30% di muka dan 70% dalam 30 hari).

<a id="review-tax-substitutions"></a>
### Periksa pemetaan pajak

Buka **Tax Mapping** pada posisi fiskal. Pilih **Tax Source** dan **Tax Destination** dari perusahaan yang sama. Keduanya harus sama-sama pajak penjualan atau sama-sama pajak pembelian. Untuk menerapkan pajak kedua, tambahkan baris dengan pajak sumber yang sama. Untuk menghapus pajak, gunakan satu baris saja dan kosongkan tujuannya. Periksa **Tax Mapping Summary** sebelum menggunakan posisi fiskal. **Available Taxes** menentukan pajak yang bisa dipilih untuk posisi tersebut.

Pilih pelanggan atau pemasok sebelum menambahkan produk. Saat mengusulkan pajak produk, pesanan pembelian dan faktur mengikuti posisi fiskal mitra. Sistem mempertahankan pilihan pajak manual, termasuk pilihan yang sengaja dikosongkan. Jika mitra berubah, periksa kembali pajak pada baris yang sudah ada.

<a id="fiscal-periods-and-locks"></a>
## Periode Fiskal dan Tanggal Kunci (Lock Dates)

1. Buka **Accounting → More → Configuration → Fiscal Periods** untuk memeriksa periode akuntansi terbuka pada tahun buku berjalan.
2. Setelah tutup buku bulanan atau tahunan selesai, tutup periode terkait (atau tetapkan tanggal kunci di **Accounting → More → Configuration → Settings**) guna mencegah posting mundur yang mengubah laporan keuangan final.
3. Hanya Administrator Akuntansi berwenang yang dapat mengubah tanggal kunci atau membuka kembali periode tertutup bila diperlukan penyesuaian audit.
4. Saat Anda memposting entri bertanggal di bulan terkunci, ERPForAll memindahkannya ke bulan terbuka pertama. **Hard Lock Date** menolaknya sampai Anda memilih tanggal yang lebih baru. Entri yang tanggalnya ditentukan ERPForAll (jadwal, penggajian, biaya karyawan, transaksi bank, dan point of sale) tetap pindah ke bulan terbuka pertama.

<a id="currency-revaluation"></a>
## Revaluasi Kurs Akhir Periode

Saldo terbuka dalam mata uang asing dicatat pada kurs saat dibukukan. Revaluasi kurs menyajikannya kembali pada kurs penutupan akhir periode, lalu membalik jurnalnya pada hari berikutnya.

Sebelum menjalankannya pertama kali, buka **Settings → Users & Companies → Companies → Accounting**. Isi **Exchange difference journal**, akun **Unrealised exchange gain** dan **loss**, serta akun **Revaluation** untuk piutang, utang, dan bank.

1. Di **Settings → Reference Data → Currencies**, masukkan kurs penutupan dengan jenis kurs **Closing**, bertanggal pada atau sebelum akhir periode.
2. Buka **Accounting → More → Accounting → Currency Revaluations**, klik **New**, lalu pilih akhir periode.
3. Klik **Compute Balances**. Daftar menampilkan saldo valas, nilai buku, kurs penutupan, dan selisih setiap saldo. Belum ada jurnal yang diposting.
4. Tinjau setiap **Unmatched Payment**. Pembayaran ini mungkin uang muka, yang tidak direvaluasi, sehingga tidak ikut dihitung. Aktifkan **Revalue** hanya jika pembayaran itu melunasi barang atau jasa yang sudah diserahkan.
5. Klik **Post**. Jurnal bertanggal akhir periode dan pembaliknya bertanggal hari berikutnya.

Run bertanda **Out of Date** tidak lagi cocok dengan pembukuan, misalnya setelah ada pembayaran bertanggal mundur. Klik **Cancel Revaluation**, lalu posting run baru. Akun lain, seperti pinjaman valas, ikut serta jika Anda mengisi **Revaluation Account** pada akun tersebut.

<a id="manual-journal-entries"></a>
## Memposting dan Membalik Entri Jurnal Manual

Gunakan entri jurnal manual untuk akrual gaji, biaya dibayar di muka, penyesuaian, atau reklasifikasi antar akun:

1. Buka **Accounting → More → Accounting → Journal Entries** lalu klik **New**.
2. Lengkapi header: **Accounting Date**, **Journal** (umumnya *Miscellaneous Operations*), **Company**, dan **Reference** yang jelas (misalnya memo akrual sewa bulanan).
3. Pada tab **Journal Items**, klik **Add a line** untuk setiap sisi debit dan kredit:
   * Pilih **Account**, **Partner** (opsional), **Label**, serta nominal **Debit** atau **Credit** (serta **Analytic Distribution** bila Controlling aktif).
   * Pastikan total Debit sama dengan total Kredit agar jurnal seimbang.
4. Klik **Save**, tinjau baris jurnal, lalu klik **Post**. ERPForAll memberikan nomor urut final (misalnya `GEN/2026/11/0003`) dan mengunci entri dari penyuntingan langsung.
5. **Membalik Entri (Reverse Entry)**: Jika entri terposting perlu dikoreksi atau akrual harus dibalik pada periode berikutnya, klik **Reverse Entry**, masukkan tanggal balik dan alasannya, lalu konfirmasi. Sistem memposting jurnal pembalik terkait (misalnya `GEN/2026/11/0004`) demi menjaga jejak audit utuh.

![Entri jurnal manual yang sudah diposting menampilkan baris debit dan kredit seimbang, nomor urut, dan tombol Reverse Entry.](../../../assets/user-manual/accounting/posted-journal-entry.webp)

<a id="troubleshooting"></a>
## Mengatasi Masalah Pengaturan Umum

* **Jurnal Gagal Diposting (Tidak Seimbang)**: Pastikan jumlah seluruh baris Debit persis sama dengan jumlah baris Kredit sesuai presisi mata uang sebelum mengklik **Post**.
* **Field Header Wajib Belum Terisi**: Pastikan **Journal**, **Date**, dan **Company** telah terisi sebelum memposting entri manual baru.
* **Galat Periode Terkunci**: Jika ERPForAll menolak posting pada tanggal lampau, pindahkan **Accounting Date** ke periode terbuka atau minta Administrator Akuntansi meninjau **Fiscal Periods** dan tanggal kunci.
