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
source_hash: "3d34730120d79b7e3b9d269dc68803e4a5eeeb17a0b2faccdae61aa296b9b45b"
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
   * **Starting Balance** dan **Ending Balance**: Masukkan saldo awal dan saldo akhir dari bank untuk dibandingkan dengan **Computed Balance**. Sistem mengusulkan saldo akhir rekening koran sebelumnya di jurnal yang sama sebagai saldo awal. Jika Anda memasukkan nilai berbeda, **Starting Balance Check** menampilkan rekening koran sebelumnya dan kedua nilai tersebut. Dalam hal ini, sistem tidak memposting otomatis setelah rekonsiliasi baris terakhir. Jika selisihnya benar, klik **Post Statement**.
4. Pada tab **Transactions**, klik **Add a line** untuk setiap baris mutasi:
   * Isi **Date**, **Label** (uraian mutasi bank), **Partner** (opsional), dan **Amount** (positif untuk dana masuk/setoran, negatif untuk dana keluar/pembayaran).
   * Secara opsional pilih **Counterpart Account** (misalnya biaya administrasi bank atau pendapatan bunga) atau pilih faktur/tagihan terbuka untuk dicocokkan.
5. Klik **Save** lalu pastikan **Computed Balance** sama dengan saldo akhir bank Anda.

Setiap baris memakai jurnal rekening koran dan ikut berubah bila jurnal diganti. Anda tidak bisa mengganti jurnal setelah ada baris yang direkonsiliasi. Buka kembali rekening koran terposting sebelum menambahkan baris.

Untuk mengimpor mutasi, tempelkan baris di **CSV Import** lalu klik **Import CSV Lines**. Sistem menolak mutasi dengan tanggal, label, nilai dan referensi yang sama dengan data di jurnal tersebut dan menunjukkan rekening koran yang memuatnya. Jika bank memang mencatat transaksi yang sama lagi, centang **Import Repeated Rows** lalu ulangi impor. Sistem menerima beberapa baris identik dalam satu impor.

![Rekening Koran tersimpan menampilkan saldo awal, saldo terhitung, dan saldo akhir beserta setiap baris transaksi mutasi.](../../../assets/user-manual/accounting/bank-statement.webp)

<a id="reconcile-lines"></a>
## Merekonsiliasi Baris Rekening Koran

1. Buka **Accounting → More → Accounting → Bank Reconciliation** untuk melihat daftar **To Reconcile** yang berisi baris mutasi belum terekon.
2. Pilih satu baris mutasi untuk memeriksa tanggal, keterangan, mitra, dan nominalnya.
3. Tentukan metode rekonsiliasi:
   * Di **Match Invoice/Bill**, pilih faktur atau tagihan yang masih memiliki piutang atau utang terbuka untuk melunasinya langsung.
   * Di **More Invoices/Bills**, tambahkan dokumen lain yang dibayar oleh transaksi tersebut. Untuk satu mitra, pembayaran sebagian melunasi dokumen dengan jatuh tempo terdekat terlebih dahulu. Sisanya tetap terbuka.
   * Di **Difference Account**, pilih akun penampung selisih antara total dokumen dan transaksi, misalnya biaya bank atau pajak yang dipotong pelanggan. Semua dokumen lalu dilunasi penuh. Untuk beberapa mitra, pelunasan harus penuh sehingga akun ini wajib jika ada selisih. Mata uang semua dokumen harus sama dengan jurnal bank.
   * Di **Match Payment**, pilih pembayaran terkonfirmasi yang dilaksanakan melalui transaksi ini. Pilihan mencakup pembayaran yang belum cocok pada jurnal dengan nilai dan arah yang sama.
   * Di **Match Payment Batch**, pilih kelompok pembayaran berstatus terkirim. Untuk setoran, pilih pembayaran pelanggan. Untuk penarikan, pilih pembayaran pemasok. Nominal transaksi harus tepat sama dengan total pembayaran.
   * **Gunakan Counterpart Account**: Untuk biaya bank, bunga, transfer antarbank, atau beban tanpa tagihan pemasok, pilih **Counterpart Account** yang sesuai (seperti *Biaya Bank* atau akun kliring/likuiditas). Jika Controlling aktif, pilih **Dimensions** untuk akun lawan ini atau kosongkan agar sistem menerapkan **Analytic Assignment Rule**. Kosongkan dimensi sebelum mencocokkan pembayaran atau dokumen.
4. Klik **Reconcile** (atau **Reconcile All** pada header rekening koran setelah semua baris memiliki pasangan yang sah).
5. ERPForAll memposting jurnal bank seimbang (misalnya `BNK1/2026/00012`), menandai baris berstatus **RECONCILED**, dan memperbarui status rekening koran secara otomatis.

![Baris rekening koran yang telah direkonsiliasi menampilkan lencana RECONCILED dan tautan langsung ke jurnal bank yang terbentuk.](../../../assets/user-manual/accounting/bank-reconciled-line.webp)

<a id="undo-reconciliation"></a>
### Membatalkan rekonsiliasi

Jika transaksi keliru dicocokkan dengan faktur, pembayaran atau akun, buka **Bank Reconciliation**, hapus filter **To Reconcile** dan klik **Undo Reconciliation** pada transaksi itu. ERPForAll membalik jurnal bank pada tanggal aslinya. Faktur atau tagihan kembali terutang, pembayaran kembali terbuka dan kelompok pembayaran kembali berstatus **Sent**. Transaksi masuk lagi ke antrean **To Reconcile**. Pilih pasangan yang benar lalu klik **Reconcile**.

Jika rekening koran sudah diposting, manajer akuntansi harus mengklik **Reopen** terlebih dahulu. Untuk periode tertutup, geser tanggal penguncian sebelum membatalkan rekonsiliasi.

<a id="verify-cash-position"></a>
## Memverifikasi Saldo Kas Setelah Rekonsiliasi

Setelah proses rekonsiliasi selesai:

1. Kembali ke **Accounting Dashboard** untuk memastikan saldo buku pada kartu jurnal Bank selaras dengan saldo rekening koran terakhir.
2. Buka **Accounting → More → Reporting → Cash Flow Statement** atau **General Ledger** (saring akun bank terkait) untuk mengaudit setiap jurnal bank yang diposting.

<a id="troubleshooting"></a>
## Mengatasi Kendala Rekonsiliasi Bank

* Pesan **"... has no open receivable or payable amount left"** muncul untuk faktur atau tagihan yang sudah dilunasi, biasanya lewat **Register Payment**. Kosongkan **Match Invoice/Bill** lalu pilih pembayaran di **Match Payment** atau kelompoknya di **Match Payment Batch**.
* Jika transfer atau cek dikembalikan, biarkan transaksi pertama. Rekonsiliasi transaksi pengembalian dengan akun piutang atau utang di **Counterpart Account** dan pelanggan atau pemasok di **Partner**. Buka **Journal Items**, pilih baris faktur lalu klik **Actions → Unreconcile**. Pilih baris pembayaran dan pengembalian lalu klik **Actions → Reconcile**. Faktur kembali terutang.
* **Selisih Saldo Akhir (Ending Balance Mismatch)**: Periksa apakah ada tanda nominal yang terbalik (penarikan harus negatif, setoran positif) atau apakah **Starting Balance** berbeda dari saldo akhir rekening koran periode sebelumnya.
* Jika ada selisih penghitungan kas, tambahkan satu baris selisih pada laporan kas. Gunakan nilai negatif untuk kekurangan kas dan pilih akun selisih kas di **Counterpart Account**.
* Sebelum Accounting versi 1.51, mutasi yang diketik pada rekening koran bank kedua bisa tercatat di bank pertama. Pembaruan memindahkan mutasi yang belum direkonsiliasi ke bank sesuai rekening korannya. Entri terposting tetap seperti semula. Untuk menemukannya, buka **Bank Reconciliation**, hapus filter **To Reconcile**, lalu kelompokkan menurut **Statement** dan **Journal**. Koreksi dengan jurnal antarbank yang bersangkutan.
* Jika mutasi bank melunasi faktur mata uang asing dengan kurs berbeda, sistem memposting laba atau rugi selisih kurs terealisasi. Ini juga berlaku bila kurs bank saat membukukan pembayaran atau kelompok pembayaran berbeda. Perusahaan perlu mengisi **Exchange difference journal**, **Exchange gain account** dan **Exchange loss account** di **Settings → Accounting → Company accounting**. Jika belum lengkap, pesan penolakan menyebutkan yang masih kosong.
