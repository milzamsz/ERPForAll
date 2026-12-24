---
schema: 1
id: user/record-and-settle-invoices
title: "Faktur Pelanggan, Tagihan Pemasok, Pembayaran, dan Nota Kredit"
description: "Membuat dan memposting faktur pelanggan dan tagihan pemasok, mencatat pembayaran parsial dan penuh, menerbitkan nota kredit, serta menggunakan pembayaran massal dan penagihan."
audience: "functional"
kind: "task"
module: "account"
version: "next"
lang: "id"
source_hash: "ab91cc0aecb2ec6f1dab012850327cd65db4779cdccc7ef1d9928377ba02cbe3"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Faktur Pelanggan, Tagihan Pemasok, Pembayaran, dan Nota Kredit

Gunakan menu **Customers** dan **Vendors** pada aplikasi **Accounting** untuk mengelola seluruh siklus Piutang (AR) dan Utang (AP)—mulai dari penyusunan dan posting dokumen, pembayaran parsial maupun penuh, nota kredit, pembayaran massal, hingga tindak lanjut piutang jatuh tempo.

<a id="before-starting"></a>
## Sebelum Memulai

Pastikan hal berikut sebelum mencatat transaksi AR/AP:

* **Perusahaan Aktif & Jurnal**: Pastikan perusahaan aktif di pojok kanan atas sudah benar dan jurnal Penjualan, Pembelian, serta Bank/Kas tersedia.
* **Data Master Mitra**: Pastikan pelanggan atau pemasok memiliki alamat penagihan, NPWP/Tax ID, dan termin pembayaran yang akurat.
* **Hak Akses Pengguna**: Membuat, memposting, dan membayar faktur/tagihan membutuhkan izin pengguna Akuntansi.

<a id="customer-invoices"></a>
## Membuat dan Memposting Faktur Pelanggan

1. Buka **Accounting → Customers → Invoices**. Strip dasbor di bagian atas menampilkan kartu ikon **Draft**, **Posted**, dan **Unpaid** lengkap dengan pemilih periode inline—klik kartu mana pun untuk menyaring seketika. Klik **+ New** untuk membuat faktur.
2. Pilih **Customer**, periksa **Invoice Date**, **Payment Terms** (atau **Due Date**), **Journal**, dan **Currency** (jurnal, perusahaan, dan tanggal bawaan terisi otomatis).
3. Pada tab **Invoice Lines**, klik **Add a line** untuk memilih **Product** (atau isi deskripsi), **Quantity**, **Unit Price**, **Discount (%)** bila ada, serta **Taxes** (misalnya `VAT 11% (Sales)`).
4. Klik **Save** lalu tinjau **Untaxed Amount**, **Tax**, dan **Total**.
5. Klik **Confirm** (atau **Post**). ERPForAll menerbitkan nomor faktur resmi (misalnya `INV/2026/00025`), memposting jurnal piutang serta pendapatan/pajak, dan menampilkan tombol **Send by Email** (dengan **Preview PDF**), **Register Payment**, serta **Credit Note**.

![Faktur Pelanggan yang sudah diposting menampilkan nomor resmi, rincian pajak, total tagihan, serta tombol Register Payment dan Credit Note.](../../../assets/user-manual/accounting/customer-invoice-posted.webp)

<a id="register-payments"></a>
## Mencatat Pembayaran Parsial dan Penuh

Anda dapat melunasi faktur atau tagihan pemasok sekaligus maupun dalam beberapa cicilan:

1. Buka faktur atau tagihan yang sudah diposting lalu klik **Register Payment**.
2. Pilih **Journal** (seperti *Main Bank* atau *Petty Cash Box*), **Payment Method**, **Payment Date**, dan **Amount**:
   * **Pembayaran Parsial**: Masukkan nominal lebih kecil dari sisa tagihan (misalnya `$100.00` dari `$333.00`). ERPForAll menghitung **Payment Difference** (`$233.00`) dan otomatis memilih **Keep open** agar sisa piutang tetap terbuka.
   * **Penghapusan Selisih (Write-Off)**: Jika selisih merupakan biaya administrasi bank, pembulatan, atau potongan pelunasan cepat, pilih **Mark as fully paid** lalu tentukan akun dan keterangan write-off.
3. Klik **Create Payment**.
4. Pada pembayaran parsial, **Amount Due** pada faktur langsung berkurang dan pembayaran tertaut di smart button **Payments**. Ulangi **Register Payment** untuk melunasi sisanya hingga status faktur menjadi **PAID** dengan Amount Due `$0.00`.

![Dialog Register Payment otomatis menghitung selisih pembayaran parsial agar Anda dapat membiarkan sisa terbuka atau menghapusnya.](../../../assets/user-manual/accounting/register-payment-partial.webp)

![Setelah lunas penuh, faktur menampilkan lencana PAID, Amount Due nol, dan tombol pintar Payments yang menautkan seluruh pembayaran.](../../../assets/user-manual/accounting/customer-invoice-paid.webp)

<a id="credit-notes"></a>
## Menerbitkan Nota Kredit dan Pengembalian (Refund)

Buka faktur pelanggan atau tagihan pemasok yang sudah diposting, lalu pilih **Credit Note**. Isi alasan dan tanggal pembalikan, lalu pilih metode sesuai jenis koreksi.

- **Partial Refund** membuka draf dengan sisa kuantitas dan harga yang masih dapat dikreditkan. Sisakan baris untuk barang atau jasa yang dikembalikan, sesuaikan kuantitasnya, lalu konfirmasi nota kredit.
- **Price Correction (No Returned Units)** mempertahankan jumlah unit yang sudah ditagih pada pesanan. Masukkan seluruh nilai koreksi untuk setiap baris di **Unit Price**. Biarkan **Quantity** dan **Discount** bernilai nol. Metode ini tidak berlaku untuk pajak tetap per unit.
- **Full Refund** mengajukan pembalikan dan rekonsiliasi seluruh nilai dokumen asal. Jika nota kredit sebagian sudah diposting, gunakan **Partial Refund** untuk sisa nilainya.

Setelah persetujuan, sistem memeriksa kembali sisa kuantitas dan nominal saat posting, termasuk nota kredit lain yang diposting bersamaan. Jika nota lain sudah diposting lebih dulu, sesuaikan draf dengan sisa yang tersedia. Selama ada nota kredit yang masih berupa draf atau sudah diposting, dokumen asal tidak dapat dikembalikan ke draf. Batalkan draf nota kredit yang tidak terpakai sebelum mengembalikan dokumen asal ke draf.

![Nota Kredit terposting membalik baris faktur terkait dan mempertahankan referensi langsung ke faktur asalnya.](../../../assets/user-manual/accounting/credit-note-posted.webp)

<a id="vendor-bills"></a>
## Mencatat dan Melunasi Tagihan Pemasok

1. Buka **Accounting → Vendors → Bills** lalu klik **New** (atau buat draf tagihan langsung dari Pesanan Pembelian—lihat [Pembelian dan Penerimaan Barang](buy-and-receive.md)).
2. Pilih **Vendor**, masukkan **Bill Date** dan nomor **Reference** faktur pemasok, serta periksa **Journal** dan **Accounting Date**.
3. Tambahkan baris beban atau persediaan pada **Invoice Lines**, periksa pajak masukan dan totalnya, klik **Save**, lalu klik **Confirm** untuk memposting (menghasilkan nomor seperti `BILL/2026/11/0021`).
4. Klik **Register Payment** saat melakukan pembayaran agar jurnal pengeluaran kas/bank tercatat dan status tagihan berubah menjadi **PAID**.

![Tagihan Pemasok yang sudah diposting mencatat kewajiban utang dan menyediakan aksi Register Payment serta retur pemasok.](../../../assets/user-manual/accounting/vendor-bill-posted.webp)

<a id="batch-followups-recurring"></a>
## Pembayaran Massal, Penagihan (Follow-Up), dan Entri Berulang

* **Batch Payments** (**Customers → Batch Payments** / **Vendors → Batch Payments**): Mengelompokkan beberapa pembayaran dari jurnal yang sama ke satu slip setoran atau batch transfer bank agar satu baris rekening koran dapat merekonsiliasi banyak faktur sekaligus.
* **Follow-up Reports** (**Customers → Follow-up Reports**): Memantau piutang pelanggan jatuh tempo berdasarkan tingkat penagihan (**Configuration → Follow-up Levels**) agar tim keuangan dapat menindaklanjuti secara sistematis.
* **Recurring & Deferred Entries** (**Accounting → More → Accounting → Recurring & Deferred**): Mengotomatisasi pengakuan pendapatan berkala, amortisasi biaya dibayar di muka, atau jadwal jurnal berulang bulanan.

<a id="troubleshooting"></a>
## Mengatasi Kendala Posting AR/AP

* **Bill Date Masih Kosong**: Tagihan pemasok wajib memiliki **Bill Date** sebelum diposting (terutama draf yang dibuat otomatis dari Pesanan Pembelian). Isi **Bill Date** pada header terlebih dahulu sebelum mengklik **Confirm**.
* **Tagihan dari Bulan Terkunci**: Jika **Hard Lock Date** menolak tagihan yang terlambat, biarkan **Bill Date** apa adanya, pindahkan **Accounting Date** ke bulan terbuka, lalu klik **Confirm** lagi.
* **Koreksi Dokumen Terposting**: Faktur dan tagihan yang sudah diposting bersifat permanen demi integritas audit. Gunakan **Credit Note** / **Refund** untuk membalik kesalahan alih-alih menghapus dokumen terposting.
* **Faktur Masih Terbuka Setelah Pembayaran**: Pastikan pembayaran diposting ke akun piutang/utang yang mengaktifkan rekonsiliasi, lalu buka tombol pintar **Payments** untuk memverifikasi pencocokannya.
