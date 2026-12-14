---
schema: 1
id: user/accounting-bank-reconciliation
title: "Rekening Koran dan Rekonsiliasi Bank"
description: "Mencatat atau mengimpor rekening koran bank dan kas, meninjau baris belum terekon, mencocokkan dengan faktur terbuka atau akun lawan, serta memposting jurnal bank."
audience: "functional"
kind: "task"
module: "account"
version: "next"
lang: "id"
source_hash: "35d5a74a993378e7b033ad10181c5f9027b5a4db92113a52ea3df19ce72d3341"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Rekening Koran dan Rekonsiliasi Bank

Rekonsiliasi bank memastikan setiap setoran dan penarikan pada rekening koran sesuai dengan buku besar akuntansi Anda. ERPForAll mendukung pencatatan manual maupun impor rekening koran, pencocokan baris mutasi dengan faktur/tagihan terbuka atau akun lawan, serta posting otomatis entri jurnal bank.

<a id="before-starting"></a>
## Prasyarat

* **Jurnal Bank atau Kas**: Daftarkan setiap rekening bank perusahaan dan kas kecil sebagai jurnal di **Accounting → More → Configuration → Journals** lengkap dengan akun likuiditasnya (misalnya `101100 Main Bank Account`).
* **Akun Mitra Dapat Direkonsiliasi**: Akun piutang dan utang wajib mengaktifkan **Allow Reconciliation** agar mutasi bank dapat melunasi faktur atau tagihan terbuka secara langsung.
* **Izin Akuntansi**: Mencatat rekening koran dan melakukan rekonsiliasi memerlukan peran pengguna Akuntansi atau Akuntan.

<a id="create-bank-statement"></a>
## Mencatat atau Mengimpor Rekening Koran

1. Buka **Accounting → More → Accounting → Bank Statements** (atau klik langsung dari kartu jurnal Bank pada **Accounting Dashboard**).
2. Klik **New** untuk mencatat rekening koran secara manual, atau gunakan fitur impor CSV saat mengunggah file mutasi dari bank.
3. Lengkapi header rekening koran:
   * **Reference**: Identitas periode atau nomor rekening koran (misalnya `Main Bank Nov 2026`).
   * **Journal**: Pilih jurnal Bank atau Kas yang sesuai.
   * **Date**: Tanggal penutupan rekening koran.
   * **Starting Balance** dan **Ending Balance**: Masukkan saldo awal dan saldo akhir dari bank untuk dibandingkan dengan **Computed Balance**.
4. Pada tab **Transactions**, klik **Add a line** untuk setiap baris mutasi:
   * Isi **Date**, **Label** (uraian mutasi bank), **Partner** (opsional), dan **Amount** (positif untuk dana masuk/setoran, negatif untuk dana keluar/pembayaran).
   * Secara opsional pilih **Counterpart Account** (misalnya biaya administrasi bank atau pendapatan bunga) atau pilih faktur/tagihan terbuka untuk dicocokkan.
5. Klik **Save** lalu pastikan **Computed Balance** sama dengan saldo akhir bank Anda.

![Rekening Koran tersimpan menampilkan saldo awal, saldo terhitung, dan saldo akhir beserta setiap baris transaksi mutasi.](../../../assets/user-manual/accounting/bank-statement.webp)

<a id="reconcile-lines"></a>
## Merekonsiliasi Baris Rekening Koran

1. Buka **Accounting → More → Accounting → Bank Reconciliation** untuk melihat daftar **To Reconcile** yang berisi baris mutasi belum terekon.
2. Pilih satu baris mutasi untuk memeriksa tanggal, keterangan, mitra, dan nominalnya.
3. Tentukan metode rekonsiliasi:
   * **Cocokkan Faktur / Tagihan Terbuka**: Pilih faktur pelanggan atau tagihan pemasok yang masih memiliki saldo terbuka untuk melunasinya langsung.
   * **Gunakan Counterpart Account**: Untuk biaya bank, bunga, transfer antarbank, atau beban tanpa tagihan pemasok, pilih **Counterpart Account** yang sesuai (seperti *Biaya Bank* atau akun kliring/likuiditas).
4. Klik **Reconcile** (atau **Reconcile All** pada header rekening koran setelah semua baris memiliki pasangan yang sah).
5. ERPForAll memposting jurnal bank seimbang (misalnya `BNK1/2026/00012`), menandai baris berstatus **RECONCILED**, dan memperbarui status rekening koran secara otomatis.

![Baris rekening koran yang telah direkonsiliasi menampilkan lencana RECONCILED dan tautan langsung ke jurnal bank yang terbentuk.](../../../assets/user-manual/accounting/bank-reconciled-line.webp)

<a id="verify-cash-position"></a>
## Memverifikasi Saldo Kas Setelah Rekonsiliasi

Setelah proses rekonsiliasi selesai:

1. Kembali ke **Accounting Dashboard** untuk memastikan saldo buku pada kartu jurnal Bank selaras dengan saldo rekening koran terakhir.
2. Buka **Accounting → More → Reporting → Cash Flow Statement** atau **General Ledger** (saring akun bank terkait) untuk mengaudit setiap jurnal bank yang diposting.

<a id="troubleshooting"></a>
## Mengatasi Kendala Rekonsiliasi Bank

* **"No open receivable/payable items left to reconcile"**: Terjadi bila baris mutasi diarahkan ke faktur/tagihan yang sudah lunas penuh melalui **Register Payment**. Kosongkan **Match Invoice/Bill** lalu arahkan baris ke akun kliring penerimaan/pembayaran tertunda (atau akun lawan likuiditas), atau pastikan hanya memilih faktur yang masih memiliki saldo terbuka.
* **Selisih Saldo Akhir (Ending Balance Mismatch)**: Periksa apakah ada tanda nominal yang terbalik (penarikan harus negatif, setoran positif) atau apakah **Starting Balance** berbeda dari saldo akhir rekening koran periode sebelumnya.
* **Mutasi Mata Uang Asing**: Saat mutasi bank melunasi faktur mata uang asing, ERPForAll otomatis menghitung selisih kurs terealisasi menggunakan akun selisih kurs perusahaan.
