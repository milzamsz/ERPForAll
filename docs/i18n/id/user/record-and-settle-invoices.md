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
source_hash: "94e00dca79af19fce9ba72b629c548f363ff070a1723a73ed3839f0413f35e90"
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
2. Pilih **Customer**, periksa **Invoice Date**, **Payment Terms** (atau **Due Date**), **Journal**, dan **Currency** (jurnal, perusahaan, dan tanggal bawaan terisi otomatis). Pelanggan dapat berupa kontak atau alamat penagihan suatu perusahaan. Faktur ditujukan kepada kontak tersebut, sedangkan nilai faktur dan pembayarannya tetap tercatat atas nama perusahaan.
3. Pada tab **Invoice Lines**, klik **Add a line** untuk memilih **Product** (atau isi deskripsi), **Quantity**, **Unit Price**, **Discount (%)** bila ada, serta **Taxes** (misalnya `VAT 11% (Sales)`). Untuk menagih dengan satuan lain, misalnya karton, pilih satuan terlebih dahulu lalu periksa harga. Sistem mengganti harga yang Anda ketik dengan harga produk dalam satuan tersebut.
4. Klik **Save** lalu tinjau **Untaxed Amount**, **Tax**, dan **Total**.
5. Klik **Confirm** (atau **Post**). ERPForAll menerbitkan nomor faktur resmi (misalnya `INV/2026/00025`), memposting jurnal piutang serta pendapatan/pajak, dan menampilkan tombol **Send by Email** (dengan **Preview PDF**), **Register Payment**, serta **Credit Note**.

![Faktur Pelanggan yang sudah diposting menampilkan nomor resmi, rincian pajak, total tagihan, serta tombol Register Payment dan Credit Note.](../../../assets/user-manual/accounting/customer-invoice-posted.webp)

<a id="register-payments"></a>
## Mencatat Pembayaran Parsial dan Penuh

Anda dapat melunasi faktur atau tagihan pemasok sekaligus maupun dalam beberapa cicilan:

1. Buka faktur atau tagihan yang sudah diposting lalu klik **Register Payment**.
2. Pilih **Journal** (seperti *Main Bank* atau *Petty Cash Box*), **Payment Method**, **Payment Date**, dan **Amount**:
   * **Pembayaran Parsial**: Masukkan nominal lebih kecil dari sisa tagihan (misalnya `$100.00` dari `$333.00`). ERPForAll menghitung **Payment Difference** (`$233.00`) dan otomatis memilih **Keep open** agar sisa piutang tetap terbuka.
   * **Penghapusan Selisih (Write-Off)**: Jika selisih merupakan biaya administrasi bank, pembulatan, atau potongan pelunasan cepat, pilih **Mark as fully paid** lalu tentukan akun dan keterangan write-off. Jika Controlling aktif, pilih **Dimensions** untuk membebankan selisih ke pusat biaya terkait atau membaginya ke beberapa pusat biaya.
3. Klik **Pay**.
4. Pada pembayaran parsial, **Amount Due** pada faktur langsung berkurang dan pembayaran tertaut di smart button **Payments**. Ulangi **Register Payment** untuk melunasi sisanya hingga status faktur menjadi **PAID** dengan Amount Due `$0.00`.

![Dialog Register Payment otomatis menghitung selisih pembayaran parsial agar Anda dapat membiarkan sisa terbuka atau menghapusnya.](../../../assets/user-manual/accounting/register-payment-partial.webp)

![Setelah lunas penuh, faktur menampilkan lencana PAID, Amount Due nol, dan tombol pintar Payments yang menautkan seluruh pembayaran.](../../../assets/user-manual/accounting/customer-invoice-paid.webp)

**Dokumen mata uang asing** dilunasi dalam mata uang yang sama. Pembayaran USD 1.000 melunasi faktur USD 1.000 berapa pun kurs pada tanggal pembayaran. Jika kurs berubah sejak tanggal faktur, ERPForAll mencatat selisihnya dalam mata uang perusahaan ke **Exchange gain account** atau **Exchange loss account** melalui **Exchange difference journal**. Manajer akuntansi mengatur ketiganya di **Settings → Accounting → Company accounting**. Membatalkan pencocokan pembayaran juga membalik entri selisih kurs.

<a id="block-payment"></a>
### Menahan pembayaran selama pemeriksaan

Klik **Block Payment** pada faktur, tagihan, atau nota kredit yang sudah diposting dan perlu diperiksa, misalnya jika tagihan melebihi jumlah barang yang diterima. **Payment Status** berubah menjadi **Blocked** dan **Register Payment** menolak pembayaran. Anda masih dapat menerbitkan nota kredit. **Amount Due** berkurang dan sisanya tetap ditahan. Manajer akuntansi mengklik **Release Payment** saat dokumen sudah boleh dibayar. Gunakan filter **Blocked for Payment** pada daftar faktur atau tagihan untuk menemukannya.

Penahanan tidak menghentikan pembayaran yang sudah ada atau yang dibuat melalui **Payments** tanpa memilih tagihan. Periksa tagihan pemasok yang ditahan sebelum mencocokkan pembayaran secara manual.

<a id="open-credits"></a>
### Menggunakan kredit atau uang muka yang masih tersedia

Nota kredit atau pembayaran yang belum digunakan dapat melunasi faktur pelanggan yang sama. Langkah berikut juga berlaku untuk tagihan pemasok.

1. Buka faktur yang sudah diposting lalu klik **Items to Reconcile**. Daftar memuat baris faktur dan semua baris terbuka milik pelanggan tersebut. **Residual Amount** menunjukkan sisa nilai masing-masing.
2. Pilih baris faktur dan kredit yang ingin digunakan, lalu klik **Actions → Reconcile**. Sistem memakai kredit tertua lebih dahulu hingga tagihan lunas. Kelebihan kredit tetap tersedia.
3. Untuk melepas kredit, buka daftar tersebut, pilih baris kredit lalu klik **Actions → Unreconcile**. Semua pencocokan pada baris itu dilepas sehingga faktur kembali terutang.

Anda juga bisa memakai nota kredit saat membayar. Klik **Register Payment** pada faktur dan tambahkan nota kredit ke **Documents**. Anda cukup membayar selisihnya. Jika nominalnya nol, **Pay** menyelesaikan pencocokan antardokumen tanpa membuat pembayaran.

<a id="undo-payment"></a>
### Membatalkan pembayaran

Jika Anda keliru mencatat pembayaran, salah memasukkan nilai atau memilih faktur, buka pembayaran lewat tombol **Payments** pada faktur lalu klik **Undo Payment**. ERPForAll membalik jurnal pembayaran dan penghapusan selisih jika ada. Faktur kembali terutang dan status pembayaran berubah menjadi **Cancelled**. Catat pembayaran yang benar.

Tombol tersebut akan memberi petunjuk jika Anda perlu melakukan langkah lain terlebih dahulu.

* Jika pembayaran sudah cocok dengan transaksi bank, buka transaksi di **Bank Reconciliation** lalu klik **Undo Reconciliation**.
* Jika pembayaran termasuk dalam kelompok yang sudah dikirim, buka kelompok itu lalu klik **Reset to Draft**.
* Jika periode faktur sudah ditutup, minta manajer akuntansi menggeser tanggal penguncian.

Pada jurnal pembayaran, **Reverse Entry** tidak tersedia karena pembalikan jurnal saja akan membuat faktur tetap berstatus lunas.

<a id="credit-notes"></a>
## Menerbitkan Nota Kredit dan Pengembalian (Refund)

Buka faktur pelanggan atau tagihan pemasok yang sudah diposting, lalu pilih **Credit Note**. Isi alasan dan tanggal pembalikan, lalu pilih metode sesuai jenis koreksi.

- **Partial Refund** membuka draf dengan sisa kuantitas dan harga yang masih dapat dikreditkan. Sisakan baris untuk barang atau jasa yang dikembalikan, sesuaikan kuantitasnya, lalu konfirmasi nota kredit. Jika dokumen awal memotong uang muka, kurangi **Unit Price** pada baris **Advance applied** dalam proporsi yang sama, atau hapus baris tersebut agar seluruh harga barang dikreditkan. Nota kredit terakhir mengambil sisa nilai persis, termasuk pembulatan pajak.
- **Price Correction (No Returned Units)** mempertahankan jumlah unit yang sudah ditagih pada pesanan. Masukkan seluruh nilai koreksi untuk setiap baris di **Unit Price**. Biarkan **Quantity** dan **Discount** bernilai nol. Metode ini tidak berlaku untuk pajak tetap per unit.
- **Full Refund** mengajukan pembalikan dan rekonsiliasi seluruh nilai dokumen asal. Jika nota kredit sebagian sudah diposting, gunakan **Partial Refund** untuk sisa nilainya.

Setelah persetujuan, sistem memeriksa kembali sisa kuantitas dan nominal saat posting, termasuk nota kredit lain yang diposting bersamaan. Jika nota lain sudah diposting lebih dulu, sesuaikan draf dengan sisa yang tersedia. Selama ada nota kredit yang masih berupa draf atau sudah diposting, dokumen asal tidak dapat dikembalikan ke draf. Batalkan draf nota kredit yang tidak terpakai sebelum mengembalikan dokumen asal ke draf.

Pada nota kredit pelanggan yang sudah diposting, pilih **Send by Email**. Periksa penerima dan isi pesan, pilih **Preview PDF**, lalu **Queue email**. Nota kredit memakai templat pesan tersendiri.

![Nota Kredit terposting membalik baris faktur terkait dan mempertahankan referensi langsung ke faktur asalnya.](../../../assets/user-manual/accounting/credit-note-posted.webp)

<a id="vendor-bills"></a>
## Mencatat dan Melunasi Tagihan Pemasok

1. Buka **Accounting → Vendors → Bills** lalu klik **New** (atau buat draf tagihan langsung dari Pesanan Pembelian—lihat [Pembelian dan Penerimaan Barang](buy-and-receive.md)).
2. Pilih **Vendor**, isi **Bill Date** dan **Vendor Invoice Number** sesuai dokumen pemasok, lalu periksa **Journal** dan **Accounting Date**.
3. Tambahkan baris beban atau persediaan pada **Invoice Lines**, periksa pajak masukan dan totalnya, klik **Save**, lalu klik **Confirm** untuk memposting (menghasilkan nomor seperti `BILL/2026/11/0021`).
4. Klik **Register Payment** saat melakukan pembayaran agar jurnal pengeluaran kas/bank tercatat dan status tagihan berubah menjadi **PAID**. Pembayaran ditujukan ke **Recipient Bank** yang tercantum pada tagihan. Anda dapat mengubahnya dalam dialog pembayaran. Jika beberapa tagihan dari pemasok yang sama mencantumkan rekening berbeda, sistem membuat satu pembayaran per rekening.

![Tagihan Pemasok yang sudah diposting mencatat kewajiban utang dan menyediakan aksi Register Payment serta retur pemasok.](../../../assets/user-manual/accounting/vendor-bill-posted.webp)

<a id="tax-at-the-tax-rate"></a>
## Pajak dengan Kurs Pajak pada Dokumen Mata Uang Asing

Beberapa otoritas pajak menerbitkan kurs sendiri, sering kali setiap minggu. Pajak kemudian terutang dalam mata uang perusahaan menurut kurs tersebut, sedangkan bagian lain dokumen tetap memakai kurs biasa (spot). ERPForAll membukukan pajak dengan kurs pajak dan selisihnya sebagai laba atau rugi selisih kurs, sehingga jumlah tagihan tidak berubah.

**Atur satu kali:**

1. Buka **Accounting → More → Configuration → Taxes**, buka pajaknya, lalu ubah **Exchange Rate** menjadi **Tax rate**. Pajak lain tetap memakai **Rate of the document**.
2. Pastikan perusahaan memiliki **Exchange gain account** dan **Exchange loss account**.
3. Jika salah satu akun ini mewajibkan cost center, tambahkan aturannya di **Accounting → More → Configuration → Analytic Assignment Rules**. Item selisih kurs tidak dapat diubah pada dokumen, sehingga tanpa aturan **Confirm** akan ditolak.

**Masukkan setiap kurs baru:** langkah ini dilakukan oleh akuntan. Buka **Accounting → More → Configuration → Tax Exchange Rates**, lalu klik **New**. Pilih **Currency**, masukkan nilai yang diterbitkan pada **Company Currency per Unit**, misalnya `16.300`, dan isi hari pertama berlakunya kurs pada **Valid From**. Kurs berlaku tujuh hari sejak hari pertamanya. Jika otoritas pajak memperpanjangnya, masukkan lagi dengan hari pertama yang baru.

Kurs ini milik perusahaan induk, dan cabangnya ikut memakainya. Hanya administrator yang dapat memasukkan kurs pajak untuk semua perusahaan: mereka mengosongkan **Company**. Kurs milik perusahaan yang masih berlaku dipakai lebih dulu daripada kurs untuk semua perusahaan. Manajer akuntansi memasukkan kurs biasa perusahaan di **Accounting → More → Configuration → Exchange Rates**. Kurs biasa untuk semua perusahaan tetap diurus administrator di **Settings → Reference Data → Currencies**.

Faktur USD 1.000 dengan pajak 11%, kurs spot 16.500, dan kurs pajak 16.300 dibukukan sebagai berikut:

| Item jurnal | USD | Mata uang perusahaan |
| --- | ---: | ---: |
| Piutang, debit | 1.110,00 | 18.315.000 |
| Pendapatan, kredit | 1.000,00 | 16.500.000 |
| Pajak, kredit (1.000 × 16.300 × 11%) | 110,00 | 1.793.000 |
| Laba selisih kurs, kredit | 0,00 | 22.000 |

Tagihan pemasok mencerminkan item yang sama di sisi sebaliknya. Jika kurs pajak lebih tinggi daripada kurs spot, selisihnya menjadi rugi. **Invoice Analysis** menampilkannya sebagai **Exchange Difference on Taxes** dan memasukkannya ke dalam total.

Setelah draf disimpan, dokumen menampilkan **Tax Date** dan, di bawah baris faktur, kurs beserta hari pertamanya, dasar pengenaan pajak, dan pajak dalam mata uang perusahaan. Tanggal pajak hanya menentukan kurs pajak. Kosongkan untuk memakai tanggal faktur, atau isi hari pajak terutang. Item selisih kurs mengikuti baris dan tanggal pajak, sehingga tidak dapat Anda ubah. Untuk mengubah draf seperti ini menjadi entri jurnal, hapus pajaknya terlebih dahulu. Jika dokumen terposting dikembalikan ke draf, tanggal pajak yang semula kosong menjadi kosong lagi dan mengikuti tanggal faktur yang baru.

**Jika kurs belum ada atau sudah kedaluwarsa**, draf menampilkan pada **Missing for the Tax** mata uang dan hari yang memerlukan kurs serta tempat akuntan menambahkannya, dan **Confirm** ditolak dengan teks yang sama. ERPForAll tidak pernah memakai kurs spot atau kurs pajak lama sebagai pengganti. Setelah kursnya ada, konfirmasi lagi. Hal yang sama terjadi jika perusahaan belum memiliki akun laba atau rugi selisih kurs.

**Nota kredit** atas dokumen tersebut memakai kurs dokumen asalnya, berapa pun kurs hari ini, dan mengembalikan pajaknya secara proporsional. Nota kredit yang menuntaskan dokumen mengembalikan sisanya secara persis. Nota kredit tanpa dokumen asal memakai tanggal pajaknya sendiri. Uang muka pesanan dan dokumen akhirnya masing-masing memakai kurs menurut tanggal pajaknya sendiri.

Pajak dalam mata uang perusahaan dihitung dan dibulatkan per baris. Mintalah konsultan pajak Anda memastikan bahwa pembulatan ini diterima. ERPForAll tidak mengunduh kurs, tidak mencetak kurs pajak pada faktur, tidak membandingkan pajak dengan faktur pajak yang Anda terima, tidak menerapkan dasar pengenaan pajak nilai lain, dan tidak memeriksa tanggal pajak terhadap tanggal kunci.

<a id="batch-followups-recurring"></a>
## Pembayaran Massal, Penagihan (Follow-Up), dan Entri Berulang

* **Batch Payments** (**Customers → Batch Payments** / **Vendors → Batch Payments**): Mengelompokkan beberapa pembayaran dari jurnal yang sama ke satu slip setoran atau batch transfer bank agar satu baris rekening koran dapat merekonsiliasi banyak faktur sekaligus. Buka tiap pembayaran dan pilih kelompok pembayaran yang masih berupa draf pada **Batch Payment**. Pembayaran melalui **Register Payment** langsung berstatus **Reconciled** dengan fakturnya dan masih bisa dimasukkan ke kelompok sampai dicocokkan dengan bank. **Cancel** pada draf pembayaran juga mengeluarkannya dari kelompok draf. Klik **Validate** pada kelompok pembayaran, lalu pilih kelompok tersebut di **Match Payment Batch** pada transaksi bank.
* Buka **Customers → Refresh Follow-ups**, pilih perusahaan untuk memperbarui **Follow-up Reports** dan menambahkan pelanggan dengan saldo jatuh tempo bersih. **As of** menampilkan tanggal kerja setempat saat pembaruan. Pembayaran dan kredit terbuka mengurangi saldo jatuh tempo lebih dahulu. Laporan mencakup seluruh kontak pelanggan. **Overdue Documents** merinci baris jatuh tempo sebelum pengurangan kredit.
* Pilih **Refresh now and daily** untuk memperbarui daftar setiap hari dengan hak akses akuntansi Anda. Setiap perusahaan hanya memiliki satu jadwal aktif. Pembaruan satu kali tidak mengubah jadwal. Untuk menghentikan jadwal Anda, pilih **Refresh now and stop my daily refresh**. Pembaruan daftar tidak mengirim pesan.
* Hubungi pelanggan lalu pilih **Log Reminder** untuk mencatat pengingat tanpa mengirim email atau SMS. **Refresh Overdue** memperbarui satu laporan tanpa menghapus riwayat. Pelanggan muncul kembali di daftar tindakan pada **Next Reminder** (bawaan tujuh hari) atau lebih awal jika naik ke tingkat berikutnya sesuai **Configuration → Follow-up Levels**.
* **Recurring & Deferred Entries** (**Accounting → More → Accounting → Recurring & Deferred**): Mengotomatisasi pengakuan pendapatan berkala, amortisasi biaya dibayar di muka, atau jadwal jurnal berulang bulanan.

<a id="troubleshooting"></a>
## Mengatasi Kendala Posting AR/AP

* **Bill Date Masih Kosong**: Tagihan pemasok wajib memiliki **Bill Date** sebelum diposting (terutama draf yang dibuat otomatis dari Pesanan Pembelian). Isi **Bill Date** pada header terlebih dahulu sebelum mengklik **Confirm**.
* **Vendor Invoice Number Already Booked**. Jika pemasok yang sama sudah memiliki tagihan terposting dengan nomor itu, **Confirm** menolak tagihan dan menyebut dokumen sebelumnya. Koreksi nomor atau batalkan draf yang terduplikasi. Untuk mengganti tagihan terposting, lakukan **Full Refund** terlebih dahulu. Jika satu faktur mencakup beberapa pesanan yang bisa digabung, pertahankan nomor asli dan [tambahkan baris dari semua pesanan tersebut ke satu draf tagihan](buy-and-receive.md#vendor-billing). Sistem tidak memeriksa tagihan tanpa nomor.
* **Tagihan dari Bulan Terkunci**: Jika **Hard Lock Date** menolak tagihan yang terlambat, biarkan **Bill Date** apa adanya, pindahkan **Accounting Date** ke bulan terbuka, lalu klik **Confirm** lagi.
* **Koreksi Dokumen Terposting**: Faktur dan tagihan yang sudah diposting bersifat permanen demi integritas audit. Gunakan **Credit Note** / **Refund** untuk membalik kesalahan alih-alih menghapus dokumen terposting.
* **Faktur masih terbuka setelah pembayaran**. Buka faktur, klik **Items to Reconcile**, pilih baris faktur dan pembayaran, lalu klik **Actions → Reconcile**. Jika pembayaran tidak muncul, periksa apakah pembukuan memakai pelanggan atau akun lain.
