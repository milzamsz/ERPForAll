---
schema: 1
id: user/work-with-customers
title: "Penawaran Penjualan, Pengiriman, Penagihan Faktur, dan Retur"
description: "Menyusun penawaran dengan daftar harga, template, dan produk opsional, mengonfirmasi pesanan penjualan, mengirim barang dengan reservasi FIFO, menerbitkan faktur reguler atau uang muka, serta menangani retur."
audience: "functional"
kind: "task"
module: "sale"
version: "next"
lang: "id"
source_hash: "7a57267034cca907fafbc4028466a2bdb8c9830cf364defc49b0b98c94fc4a96"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Penawaran Penjualan, Pengiriman, Penagihan Faktur, dan Retur

Aplikasi **Sales** mengelola seluruh siklus **Order-to-Cash**: menyusun penawaran pelanggan dengan daftar harga, diskon, margin, dan produk opsional, mengonfirmasi pesanan penjualan ke pengiriman gudang, menerbitkan faktur reguler atau uang muka, serta menangani retur pelanggan dan nota kredit.

<a id="before-starting"></a>
## Prasyarat dan Peran Pengguna

* **Sales User (Own Documents / All Documents)**: Menyiapkan penawaran, menyunting baris draf, dan mengonfirmasi pesanan penjualan.
* **Sales Administrator**: Mengatur Pengaturan Penjualan, Template Penawaran, Daftar Harga, Diskon & Loyalitas, Tim Penjualan, serta mengunci/membuka pesanan terkonfirmasi.
* **Inventory User**: Memvalidasi Pengiriman Keluar (Delivery Order) dan penerimaan retur pelanggan.
* **Accounting User** dapat membuka pesanan terkonfirmasi melalui **Accounting → Customers → Sales Orders**, membuat faktur dan menagih uang muka, memposting faktur pelanggan, mencatat pembayaran, serta menerbitkan nota kredit. Untuk mengubah ketentuan penjualan atau melihat rincian harga pokok yang dibatasi, pengguna memerlukan izin Sales yang sesuai.

<a id="create-quote"></a>
## Membuat Penawaran dengan Daftar Harga, Template, dan Produk Opsional

1. Mengklik **Sales** di bilah samping membuka **Sales Overview** (ringkasan tim penjualan). Untuk mengelola penawaran langsung, buka **Sales → Orders → Quotations** (atau klik **New Quotation** dari peluang CRM; lihat [CRM: Prospek, Pipeline & Prakiraan](crm-leads-and-pipeline.md)). Strip dasbor di bagian atas menampilkan kartu ikon interaktif **Quotations**, **Sales Orders**, dan **To Invoice** beserta pemilih periode inline (`Last 7 days`, `This month`, dll.)—klik kartu mana pun untuk menyaring daftar seketika. Klik **+ New** untuk membuat penawaran baru.
2. Pilih **Customer**. ERPForAll otomatis mengisi **Invoice Address**, **Delivery Address**, **Salesperson**, dan **Sales Team**.
3. Pilih **Pricelist** (misalnya *Harga Grosir* atau *Harga Rupiah*) dan secara opsional gunakan **Quotation Template** (diatur di **Sales → Configuration → Quotation Templates**) untuk mengisi paket produk serta produk opsional sekaligus.
4. Pada tab **Order Lines**, klik **Add a line** (selalu pilih produk dari daftar dropdown):
   * Masukkan **Quantity**, periksa **Unit Price** dari daftar harga, dan tambahkan **Discount (%)** bila disetujui (misalnya `5%`).
   * Tinjau perhitungan langsung **Subtotal**, **Tax**, **Total**, dan **Margin** (`$382.50 / 29.82%`).
5. Secara opsional buka tab **Optional Products** untuk menawarkan produk pelengkap pada penawaran.
6. Klik **Save**. ERPForAll memberikan nomor penawaran (misalnya `S00021`). Anda dapat mengklik **Send by Email** (dengan **Preview PDF**) untuk mengirimkan penawaran berformat PDF langsung ke pelanggan. Jika Anda sudah mengirim penawaran melalui saluran lain, pilih **Mark as Sent**. Penawaran yang perlu ditandatangani akan terlihat di portal pelanggan tanpa mengirim email lagi.

![Daftar Penawaran Penjualan dilengkapi strip dasbor satu baris dengan kartu Quotations, Sales Orders, To Invoice, serta pemilih periode inline.](../../../assets/user-manual/sales/quotations-dashboard-strip.webp)

![Draf Penawaran menampilkan pelanggan, daftar harga, baris diskon, perhitungan margin langsung, dan tab Optional Products.](../../../assets/user-manual/sales/quotation-draft.webp)

<a id="confirm-order"></a>
## Mengonfirmasi Penawaran Menjadi Pesanan Penjualan

1. Tinjau total, gudang pengiriman, dan termin pembayaran pada penawaran.
2. Klik **Confirm**.
   * Dokumen berubah dari **Quotation** menjadi **Sales Order** dengan nomor yang sama (`S00021`).
   * Untuk produk fisik, ERPForAll otomatis membentuk pengiriman keluar yang dapat dibuka lewat tombol pintar **Delivery** (`1 Delivery`).
   * Tombol **Create Invoice** menjadi aktif untuk menagih baris yang memenuhi syarat.

![Pesanan Penjualan terkonfirmasi menampilkan status Sales Order, tombol pintar Delivery tertaut, dan aksi Create Invoice.](../../../assets/user-manual/sales/sales-order-confirmed.webp)

<a id="deliver-and-return"></a>
## Mengirim Barang dan Menangani Retur Pelanggan

<a id="validate-delivery"></a>
### Memvalidasi Pengiriman Keluar
1. Klik tombol pintar **Delivery** pada Pesanan Penjualan terkonfirmasi (misalnya `Main/OUT/00023`).
2. Periksa reservasi stok (ERPForAll otomatis mencadangkan stok lot/seri mengikuti aturan FIFO) dan pastikan kolom **Done / Quantity** sesuai jumlah yang dikirim.
3. Klik **Validate**. Status pengiriman berpindah ke **Done**, dan kembali ke Pesanan Penjualan memastikan **Delivery Quantity** otomatis terbarui.

![Delivery Order berstatus Done memastikan barang keluar dari stok gudang dan memperbarui kuantitas terkirim pada Pesanan Penjualan.](../../../assets/user-manual/sales/delivery-done.webp)

<a id="customer-returns"></a>
### Memproses Retur Pelanggan
1. Buka Delivery Order yang sudah selesai (`Done`) lalu klik **Return**.
2. ERPForAll membentuk dokumen penerimaan balik (`Main/IN/...`) dari Customers kembali ke stok gudang.
3. Klik **Return All** untuk mengisi seluruh kuantitas kiriman awal sekaligus, atau buka baris perpindahan stok untuk mengisi jumlah retur sebagian pada **Demand** (misalnya `1` unit), lalu klik **Confirm** dan **Validate** untuk memasukkan kembali barang ke gudang.

<a id="invoicing-and-credit-notes"></a>
## Penagihan Faktur (Reguler vs. Uang Muka) dan Nota Kredit

Untuk menagih beberapa pesanan sekaligus, pilih pesanan terkonfirmasi pada daftar, lalu klik **Actions → Create Combined Invoice**.
Perusahaan, pelanggan, alamat faktur, mata uang, syarat pembayaran, dan tenaga penjual harus sama pada semua pesanan.
Setiap pesanan harus memiliki baris yang dapat ditagih. Proses nota kredit dan pesanan yang masih memiliki saldo uang muka secara terpisah.
Draf faktur memuat satu bagian untuk setiap pesanan. Jika ada pesanan yang tidak memenuhi syarat, semua pesanan yang dipilih tetap seperti semula.

Untuk menagih satu pesanan, ikuti langkah berikut.

1. Buka Pesanan Penjualan terkonfirmasi lalu klik **Create Invoice** (membutuhkan hak akses Accounting).
2. Pada wizard **Create Invoice**, pilih metode penagihan (dengan mengklik lingkaran radio maupun labelnya):
   * **Regular Invoice**: Menagih seluruh kuantitas dipesan atau terkirim yang belum difakturkan (sesuai Invoicing Policy produk).
   * **Down Payment (percentage)**: Menagih uang muka persentase (misalnya `30%`) sebelum pengiriman; otomatis diperhitungkan sebagai pengurang pada faktur reguler akhir.
   * **Down Payment (fixed amount)**: Menagih uang muka nominal tetap.
3. Klik **Create Draft Invoice**, tinjau Faktur Pelanggan (`INV/...`), klik **Confirm** untuk memposting, kirimkan ke pelanggan lewat **Send by Email** (dengan **Preview PDF**) bila perlu, lalu klik **Register Payment** saat pembayaran diterima.
4. Bila pelanggan meretur sebagian kiriman, buka faktur terposting, klik **Credit Note**, isi alasan retur, sesuaikan kuantitas baris retur (misalnya `1` unit), lalu posting Nota Kredit parsial (`RINV/...`).

Jika Anda sepakat untuk tidak menagih sebagian pesanan yang sudah dikonfirmasi, pilih **Close Invoicing**. Faktur yang sudah ada tetap berlaku. Pilih **Reopen Invoicing** untuk menagih lagi. Saat pesanan yang dibatalkan diubah kembali menjadi penawaran, penagihan dibuka kembali dan tanda tangan lama dihapus.

![Wizard Create Invoice mendukung Faktur Reguler maupun Uang Muka persentase atau nominal tetap langsung dari Pesanan Penjualan.](../../../assets/user-manual/sales/create-invoice-wizard.webp)

<a id="handle-failure"></a>
## Mengatasi Kendala Pesanan Penjualan

* **Galat Pencarian Produk Inline (`Missing required field 'Name'`)**: Saat menambah baris produk, selalu pilih produk dari daftar saran dropdown daripada menekan **Enter** pada kolom kosong.
* **Membatalkan Pesanan Penjualan Terkonfirmasi**: Batalkan terlebih dahulu dokumen **Delivery** yang masih terbuka sebelum membatalkan Pesanan Penjualan.

Untuk studi kasus menyeluruh lengkap dengan nomor dokumen nyata, pergerakan stok, dan jurnal akuntansi, lihat [Contoh Full Cycle Penjualan: Order-to-Cash End-to-End](sales-full-cycle-example.md).
