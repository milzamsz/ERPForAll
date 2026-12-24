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
source_hash: "fa0b99fc7e11728f12c65679234e0b61031211f62accd1cd8e037f341304ad55"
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

<a id="tax-exchange-rate"></a>
## Pajak dengan Kurs Sendiri

Beberapa peraturan mewajibkan kurs resmi untuk pajak, bukan kurs pembukuan. Di Indonesia, PPN atas faktur dalam valuta asing memakai kurs Menteri Keuangan pada hari faktur pajak seharusnya dibuat.

Atur satu kali:

1. Buka **Accounting → More → Configuration → Taxes**, lalu pajaknya. Isi **Exchange Rate** dengan **Tax rate**. Biarkan pajak lain pada **Rate of the document**.
2. Jika pajak dihitung dari sebagian harga dengan tarif lebih tinggi, misalnya 12% dari 11/12 harga, biarkan tarifnya 11% dan isi 12 pada **Rate on Tax Invoice (%)**. Dokumen kemudian menampilkan dasar pengenaan pajak yang sudah dikurangi.
3. Periksa akun **exchange gain** dan **exchange loss** perusahaan.

Masukkan kurs resmi setiap minggu di **Settings → Reference Data → Currencies**: buka mata uangnya, tambahkan kurs dengan **Rate Type** *Tax*, hari pertamanya, dan nilainya pada **Company Currency per Unit** (16.300 untuk satu dolar). Kurs pajak berlaku 7 hari. Isi **Valid Until** hanya jika keputusan menteri menyebut hari terakhir yang lain.

Pada faktur atau tagihan dalam valuta asing:

* **Tax Date** menentukan kursnya. Kosongkan untuk memakai tanggal faktur. Ubah jika faktur pajak seharusnya dibuat pada hari lain.
* Tab **Taxes in Company Currency** menampilkan kurs, harga dalam rupiah, dasar pengenaan pajak, dan pajaknya.
* Piutang atau utang serta pendapatan atau biaya tetap memakai kurs pembukuan. Selisihnya menjadi item **Tax exchange difference** pada akun laba atau rugi selisih kurs.
* Tanpa kurs yang berlaku, draf menjelaskan kekurangannya pada **Tax Rate Missing** dan tidak dapat diposting. Kurs lain tidak dipakai sebagai pengganti.
* Pada tagihan pemasok, centang **Tax Invoice Received** setelah faktur pajaknya diterima, lalu isi pajaknya pada **Tax on Tax Invoice**. Posting berhenti jika nilainya berbeda. Perbaiki tanggal pajaknya, atau klik **Confirm Tax Difference**. Konfirmasi hanya berlaku untuk selisih itu.
* Nota kredit mengembalikan pajak dengan kurs dokumen asalnya, dan dilaporkan pada masa pajak menurut tanggal pajaknya sendiri.
* Tanggal pajak di periode yang sudah dikunci untuk pajak akan ditolak.
* Faktur yang sudah terbit dari sistem lain mempertahankan item pajaknya sendiri. Biarkan pajaknya memakai kurs dokumen selama impor.

**Accounting → More → Accounting → Taxes by Tax Date** menampilkan pajak ini per bulan, termasuk untuk dokumen dalam rupiah. Gunakan untuk menyiapkan SPT Masa. **Tax Report** mengikuti tanggal akuntansi.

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
