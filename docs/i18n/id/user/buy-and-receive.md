---
schema: 1
id: user/buy-and-receive
title: "Pembelian, Penerimaan Barang, dan Tagihan Pemasok"
description: "Membuat permintaan penawaran (RFQ), mengonfirmasi dan menyetujui pesanan pembelian, menerima pengiriman parsial dengan backorder, membuat tagihan pemasok 3-way match, serta menangani retur pembelian."
audience: "functional"
kind: "task"
module: "purchase"
version: "next"
lang: "id"
source_hash: "8892a2d3c3becad5e07ea50aa90f3e27c884f95b9ae80895f900378ed1d47469"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Pembelian, Penerimaan Barang, dan Tagihan Pemasok

Bab ini memandu alur **Procure-to-Pay** lengkap di ERPForAll—mulai dari membuat Permintaan Penawaran (RFQ), mengonfirmasi Pesanan Pembelian (PO), memproses penerimaan barang parsial dengan backorder di gudang, menerbitkan Tagihan Pemasok dengan pencocokan 3 arah (3-Way Match), hingga retur barang ke pemasok.

<a id="before-starting"></a>
## Prasyarat dan Peran

* **Purchase User**: Membuat RFQ, menyunting baris produk, dan mengonfirmasi pesanan di bawah batas persetujuan perusahaan.
* **Purchase Administrator**: Menyetujui pesanan yang melewati batas persetujuan ganda (**Approve Order**), mengunci/membuka pesanan terkonfirmasi, dan mengatur Konfigurasi Pembelian.
* **Inventory User**: Memvalidasi penerimaan barang dan backorder di **Inventory → Operations → Receipts**.
* **Accounting User** dapat memakai **Create Bill**, **Bill Remaining** dan **Register Deposit** pada pesanan terkonfirmasi yang dapat dibaca, mengisi **Bill Date**, memposting tagihan dan mencatat pembayaran pemasok. Tindakan ini tidak memberi hak untuk menyunting pesanan.

<a id="request-quotation"></a>
## Membuat Permintaan Penawaran (RFQ)

1. Mengklik **Purchase** di bilah samping membuka **Purchase Overview** (atau buka **Purchase → Orders → Requests for Quotation**). Strip dasbor di atas tabel menampilkan kartu ikon **RFQs**, **To Approve**, **Purchase Orders**, dan **Waiting Bills** lengkap dengan pemilih periode inline—klik kartu mana pun untuk menyaring seketika. Klik **+ New** untuk membuat RFQ baru.
2. Pilih **Vendor** (untuk membuka direktori pemasok secara langsung, pilih **Purchase → Orders → Vendors** yang otomatis mengaktifkan filter chip **Vendors**) serta periksa **Order Deadline**, **Expected Arrival**, **Currency**, dan **Buyer**.
3. Pada tab **Products**, klik **Add a line** lalu pilih produk, **Quantity**, **Unit**, **Unit Price** (otomatis terisi bila cocok dengan Vendor Pricelist), dan **Taxes**.
4. Klik **Save**. ERPForAll memberikan nomor urut pembelian (misalnya `PO00023`) serta menghitung subtotal, pajak, dan total akhir.
5. Klik **Send by Email** untuk mengirim RFQ beserta PDF kepada pemasok. Periksa alamat dan isi pesan terlebih dahulu. Anda bisa mengirim pesanan yang sudah dikonfirmasi dengan cara yang sama.

<a id="confirm-and-approve"></a>
## Mengonfirmasi dan Menyetujui Pesanan Pembelian

1. Tinjau harga pemasok dan kuantitas pada RFQ lalu klik **Confirm Order**.
2. Jika total pesanan berada di bawah ambang persetujuan ganda, status langsung menjadi **Purchase Order** dan sistem membentuk dokumen penerimaan gudang (dapat dibuka lewat tombol pintar **Receipt**).
3. Jika total pesanan mencapai atau melebihi batas minimum persetujuan kedua (diatur pada **Purchase → Configuration → Settings**), status berpindah ke **To Approve** hingga Purchase Administrator mengklik **Approve Order**.

![Pesanan Pembelian yang terkonfirmasi mengunci pemasok dan mata uang, menampilkan status Purchase Order, serta menautkan langsung tombol pintar Receipt gudang.](../../../assets/user-manual/purchasing/confirmed-po.webp)

<a id="receive-goods"></a>
## Menerima Barang dan Menangani Backorder Parsial

Untuk mengingatkan pemasok, centang **Ask Confirmation** pada tab **Other Info**, lalu isi **Days Before Receipt**. Setelah pesanan dikonfirmasi, ERPForAll mengirim satu email pengingat pada hari yang ditentukan jika barang belum diterima. Untuk langsung mengirimnya, klik **Reminder**. Pemasok harus memiliki alamat email.

Jika pemasok menyepakati jadwal baru, ubah **Expected Arrival** pada baris pesanan. Jadwal penerimaan yang masih terbuka dan perhitungan tingkat ketepatan waktu pemasok (**On-Time Delivery**) akan mengikuti tanggal tersebut.

Saat kiriman tiba di gudang:

1. Klik tombol pintar **Receipt** pada Pesanan Pembelian terkonfirmasi (atau buka **Inventory → Operations → Receipts** dan cari nomor PO pada **Source Document**).
2. Pada tab **Detailed Operations**, ubah kolom **Quantity / Done** sesuai jumlah fisik yang benar-benar diterima (misalnya isi `6` saat pesanan berjumlah `10`).
3. Klik **Validate**.
4. Bila jumlah diterima lebih kecil dari pesanan, dialog **Remaining demand** menawarkan pilihan:
   * **Create Backorder**: Membuat dokumen penerimaan terbuka terpisah untuk sisa `4` unit (`Back Order of Main/IN/...`).
   * **Close Remaining Demand / No Backorder**: Menutup penerimaan pada `6` unit tanpa menunggu kiriman susulan.

   Jika penerimaan di gudang berlangsung dalam dua atau tiga tahap, Anda bisa langsung menyimpan `6` unit tersebut. Sisa transfer ke stok tetap terbuka untuk `4` unit berikutnya.
5. Kembali ke Pesanan Pembelian: **Received Qty** menampilkan `6`, dan setelah backorder sisa `4` unit divalidasi, **Received Qty** menjadi `10` dengan status **Waiting Bills**.

![Saat barang datang lebih sedikit dari pesanan, dialog Remaining demand memungkinkan Anda membuat dokumen backorder untuk sisanya.](../../../assets/user-manual/purchasing/backorder-dialog.webp)

<a id="vendor-billing"></a>
## Membuat dan Memverifikasi Tagihan Pemasok (3-Way Match)

1. Pada Pesanan Pembelian yang barangnya sudah diterima, klik **Create Bill**.
2. ERPForAll membuka draf Tagihan Pemasok berisi kuantitas diterima, harga PO, pajak masukan, **Bill Date** bawaan otomatis, serta status **Purchase Match** (**Matched** ketika kuantitas dipesan, diterima, dan ditagih cocok pada pencocokan 3 arah).
3. Masukkan **Vendor Invoice Number** dan **Bill Date** sesuai faktur pemasok. Cocokkan nilai tiap baris dengan faktur tersebut lalu klik **Confirm** untuk memposting tagihan (`BILL/...`).
4. Klik **Register Payment** untuk melunasi tagihan hingga berstatus **PAID**. Pada PO, **Billed Qty** terbarui dan status berubah menjadi **Fully Billed**.

![Tagihan Pemasok yang dibuat dari Pesanan Pembelian memverifikasi kesesuaian jumlah dipesan, diterima, dan ditagih dengan status Purchase Match: Matched.](../../../assets/user-manual/purchasing/vendor-bill-3way-match.webp)

<a id="purchase-returns"></a>
## Mengembalikan Barang ke Pemasok (Retur Pembelian)

Jika barang yang sudah diterima ternyata rusak atau ditolak setelah validasi:

1. Buka dokumen **Receipt** berstatus `Done` dari tombol pintar **Receipt** di PO lalu klik **Return**.
2. ERPForAll membentuk dokumen pengiriman balik (`Return of Main/IN/...` dari `Main/Stock` menuju `Vendors`).
3. Klik **Return All** untuk mengisi seluruh kuantitas penerimaan sekaligus, atau isi jumlah retur sebagian pada **Demand** di baris perpindahan stok (misalnya `1` unit), lalu klik **Confirm** dan **Validate** untuk mengeluarkan barang retur dari gudang.
4. Jika tagihan pemasok sudah diposting, buka tagihan tersebut, klik **Credit Note**, lalu pilih **Partial Refund**. Sisakan hanya unit yang diretur lalu klik **Confirm**. Pengembalian yang dibuat langsung lewat **Vendors → Refunds** tidak tertaut ke pesanan sehingga statusnya tetap **Waiting Bills**.

<a id="handle-failure"></a>
## Mengatasi Kendala Pembelian & Penerimaan

* **Menyesuaikan Tanggal Faktur Pemasok**: Meski **Create Bill** mengisi **Bill Date** secara otomatis, selalu sesuaikan tanggalnya dengan faktur fisik dari pemasok sebelum mengklik **Confirm** agar umur utang dan periode pajak akurat.
* **Kesalahan Konfigurasi Gudang Saat Konfirmasi PO**: Pastikan perusahaan memiliki gudang aktif dengan tipe operasi penerimaan yang valid di **Inventory → Configuration → Warehouses** dan **Operation Types**.
* **Mengubah jumlah pesanan terkonfirmasi**. Ubah kuantitas di baris pesanan lalu simpan. Dokumen **Receipt** yang masih terbuka ikut berubah. Jika penerimaan sudah selesai, sistem membuat penerimaan baru untuk tambahan unit. Gunakan RFQ baru untuk produk lain.
* **Penerimaan yang keliru dibatalkan**. Klik **Create Receipt** di pesanan terkonfirmasi untuk menerima barang yang belum diterima dan belum tercantum pada penerimaan terbuka. Setelah **Cancel** lalu **Set to Draft**, konfirmasi ulang pesanan untuk membuat penerimaan baru.
* **Nomor pesanan pemasok** bisa Anda masukkan di **Vendor Reference** setelah konfirmasi selama pesanan belum dikunci. Pilih termin pembayaran sebelum konfirmasi.
* **Kelebihan tagihan pada satu baris**. Untuk menagih baris lain, klik **Bill Remaining**. Koreksi draf tagihan atau gunakan **Credit Note** pada tagihan yang sudah diposting untuk unit yang melebihi penerimaan.
* **Satu faktur pemasok untuk beberapa pesanan**. Simpan draf tagihan dengan nama pemasok dan nomor faktur asli. Sebelum memposting, klik **Add Purchase Order Lines**, pilih pesanan terkonfirmasi dengan sisa kuantitas yang bisa ditagih lalu klik **Add Lines**. Ulangi untuk setiap pesanan dengan pemasok, perusahaan, mata uang dan termin pembayaran yang sama. Tiap baris tetap terhubung ke pesanan asal dan membawa pajaknya. Menambahkan ulang pesanan yang sudah tertaut tidak mengubah tagihan. Baris manual tetap ada, jadi cukup masukkan biaya tambahan secara manual. Untuk pesanan dengan uang muka yang belum dipotong, buat tagihan terpisah dari pesanan tersebut agar uang muka diperhitungkan.
* **Penagihan Penerimaan Parsial**: Saat kebijakan penagihan berbasis **Received Quantities** aktif, ERPForAll hanya menagih jumlah yang sudah divalidasi di gudang. Validasi backorder terlebih dahulu sebelum menagih sisanya.

Untuk studi kasus menyeluruh dari Blanket Agreement dan RFQ Alternatif hingga backorder, tagihan 3-way match, pembayaran, dan retur, lihat [Contoh Full Cycle Pembelian: Procure-to-Pay End-to-End](purchasing-full-cycle-example.md).
