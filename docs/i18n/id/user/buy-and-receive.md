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
source_hash: "2acd45217cb4f9d682daa1032b78811b9a5e51fa2a8685f720e5913ad2b0b6ab"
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
* **Accounting User**: Membuat draf tagihan pemasok dari PO terkonfirmasi, mengisi **Bill Date**, memposting tagihan ke jurnal Pembelian, dan mencatat pembayaran pemasok.

<a id="request-quotation"></a>
## Membuat Permintaan Penawaran (RFQ)

1. Mengklik **Purchase** di bilah samping membuka **Purchase Overview** (atau buka **Purchase → Orders → Requests for Quotation**). Strip dasbor di atas tabel menampilkan kartu ikon **RFQs**, **To Approve**, **Purchase Orders**, dan **Waiting Bills** lengkap dengan pemilih periode inline—klik kartu mana pun untuk menyaring seketika. Klik **+ New** untuk membuat RFQ baru.
2. Pilih **Vendor** (untuk membuka direktori pemasok secara langsung, pilih **Purchase → Orders → Vendors** yang otomatis mengaktifkan filter chip **Vendors**) serta periksa **Order Deadline**, **Expected Arrival**, **Currency**, dan **Buyer**.
3. Pada tab **Products**, klik **Add a line** lalu pilih produk, **Quantity**, **Unit**, **Unit Price** (otomatis terisi bila cocok dengan Vendor Pricelist), dan **Taxes**.
4. Klik **Save**. ERPForAll memberikan nomor urut pembelian (misalnya `PO00023`) serta menghitung subtotal, pajak, dan total akhir.

<a id="confirm-and-approve"></a>
## Mengonfirmasi dan Menyetujui Pesanan Pembelian

1. Tinjau harga pemasok dan kuantitas pada RFQ lalu klik **Confirm Order**.
2. Jika total pesanan berada di bawah ambang persetujuan ganda, status langsung menjadi **Purchase Order** dan sistem membentuk dokumen penerimaan gudang (dapat dibuka lewat tombol pintar **Receipt**).
3. Jika total pesanan mencapai atau melebihi batas minimum persetujuan kedua (diatur pada **Purchase → Configuration → Settings**), status berpindah ke **To Approve** hingga Purchase Administrator mengklik **Approve Order**.

![Pesanan Pembelian yang terkonfirmasi mengunci pemasok dan mata uang, menampilkan status Purchase Order, serta menautkan langsung tombol pintar Receipt gudang.](../../../assets/user-manual/purchasing/confirmed-po.webp)

<a id="receive-goods"></a>
## Menerima Barang dan Menangani Backorder Parsial

Saat kiriman tiba di gudang:

1. Klik tombol pintar **Receipt** pada Pesanan Pembelian terkonfirmasi (atau buka **Inventory → Operations → Receipts** dan cari nomor PO pada **Source Document**).
2. Pada tab **Detailed Operations**, ubah kolom **Quantity / Done** sesuai jumlah fisik yang benar-benar diterima (misalnya isi `6` saat pesanan berjumlah `10`).
3. Klik **Validate**.
4. Bila jumlah diterima lebih kecil dari pesanan, dialog **Remaining demand** menawarkan pilihan:
   * **Create Backorder**: Membuat dokumen penerimaan terbuka terpisah untuk sisa `4` unit (`Back Order of Main/IN/...`).
   * **Close Remaining Demand / No Backorder**: Menutup penerimaan pada `6` unit tanpa menunggu kiriman susulan.
5. Kembali ke Pesanan Pembelian: **Received Qty** menampilkan `6`, dan setelah backorder sisa `4` unit divalidasi, **Received Qty** menjadi `10` dengan status **Waiting Bills**.

![Saat barang datang lebih sedikit dari pesanan, dialog Remaining demand memungkinkan Anda membuat dokumen backorder untuk sisanya.](../../../assets/user-manual/purchasing/backorder-dialog.webp)

<a id="vendor-billing"></a>
## Membuat dan Memverifikasi Tagihan Pemasok (3-Way Match)

1. Pada Pesanan Pembelian yang barangnya sudah diterima, klik **Create Bill** (membutuhkan hak akses Purchase sekaligus Accounting).
2. ERPForAll membuka draf Tagihan Pemasok berisi kuantitas diterima, harga PO, pajak masukan, **Bill Date** bawaan otomatis, serta status **Purchase Match** (**Matched** ketika kuantitas dipesan, diterima, dan ditagih cocok pada pencocokan 3 arah).
3. Verifikasi **Bill Date** serta nomor referensi faktur pemasok, cocokkan dengan tagihan fisik dari pemasok, lalu klik **Confirm** untuk memposting (`BILL/...`).
4. Klik **Register Payment** untuk melunasi tagihan hingga berstatus **PAID**. Pada PO, **Billed Qty** terbarui dan status berubah menjadi **Fully Billed**.

![Tagihan Pemasok yang dibuat dari Pesanan Pembelian memverifikasi kesesuaian jumlah dipesan, diterima, dan ditagih dengan status Purchase Match: Matched.](../../../assets/user-manual/purchasing/vendor-bill-3way-match.webp)

<a id="purchase-returns"></a>
## Mengembalikan Barang ke Pemasok (Retur Pembelian)

Jika barang yang sudah diterima ternyata rusak atau ditolak setelah validasi:

1. Buka dokumen **Receipt** berstatus `Done` dari tombol pintar **Receipt** di PO lalu klik **Return**.
2. ERPForAll membentuk dokumen pengiriman balik (`Return of Main/IN/...` dari `Main/Stock` menuju `Vendors`).
3. Klik **Return All** untuk mengisi seluruh kuantitas penerimaan sekaligus, atau isi jumlah retur sebagian pada **Demand** di baris perpindahan stok (misalnya `1` unit), lalu klik **Confirm** dan **Validate** untuk mengeluarkan barang retur dari gudang.
4. Buat **Vendor Refund / Nota Kredit Pemasok** di Akuntansi jika tagihan pemasok sudah diposting.

<a id="handle-failure"></a>
## Mengatasi Kendala Pembelian & Penerimaan

* **Menyesuaikan Tanggal Faktur Pemasok**: Meski **Create Bill** mengisi **Bill Date** secara otomatis, selalu sesuaikan tanggalnya dengan faktur fisik dari pemasok sebelum mengklik **Confirm** agar umur utang dan periode pajak akurat.
* **Kesalahan Konfigurasi Gudang Saat Konfirmasi PO**: Pastikan perusahaan memiliki gudang aktif dengan tipe operasi penerimaan yang valid di **Inventory → Configuration → Warehouses** dan **Operation Types**.
* **Penagihan Penerimaan Parsial**: Saat kebijakan penagihan berbasis **Received Quantities** aktif, ERPForAll hanya menagih jumlah yang sudah divalidasi di gudang. Validasi backorder terlebih dahulu sebelum menagih sisanya.

Untuk studi kasus menyeluruh dari Blanket Agreement dan RFQ Alternatif hingga backorder, tagihan 3-way match, pembayaran, dan retur, lihat [Contoh Full Cycle Pembelian: Procure-to-Pay End-to-End](purchasing-full-cycle-example.md).
