---
schema: 1
id: user/purchase-requests-and-budget-reservations
title: "Permintaan Pembelian (Purchase Requests) dan Reservasi Anggaran"
description: "Mencatat kebutuhan pengadaan departemen melalui Purchase Requests, mencadangkan dana anggaran saat disetujui, mengonversi permintaan menjadi Pesanan Pembelian dan Tagihan Pemasok, serta merekonsiliasi saldo Reserved, Committed, dan Actual."
audience: "functional"
kind: "task"
module: "purchase"
version: "next"
lang: "id"
source_hash: "20b41a8a9ec08822643bd371f33a3dc79db14eeffa10548fe28e36342ae5424a"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Permintaan Pembelian (Purchase Requests) dan Reservasi Anggaran

Fitur **Purchase Requests** (`purchase` terintegrasi dengan `account` dan `account_reporting`) memungkinkan setiap departemen mengajukan kebutuhan pembelian internal dan langsung mencadangkan estimasi biaya terhadap anggaran beban atau belanja modal yang telah dirilis begitu permintaan disetujui—bahkan sebelum tim pengadaan meminta penawaran pemasok atau menerbitkan Pesanan Pembelian.

<a id="before-starting"></a>
## Prasyarat dan Pengaturan Anggaran

* **Purchase User (`purchase.group_purchase_user`)**: Membuat draf **Purchase Requests**, mengajukan permintaan kebutuhan, serta mengonversi permintaan yang disetujui menjadi **Requests for Quotation** dan **Purchase Orders**.
* **Purchase Manager (`purchase.group_purchase_manager`) / Penyetuju Berwenang**: Meninjau dan menyetujui **Purchase Requests** (yang memicu pencadangan dana) atau menutup permintaan yang tidak terpakai untuk melepaskan sisa dana cadangan.
* **Kontrol Ketersediaan Anggaran (AVC)**: Siapkan anggaran yang sudah dirilis beserta profil pelacakan pengadaan di modul **Accounting** (lihat [Controlling, Anggaran, dan Aset Tetap](accounting-controlling-budgets-assets.md)). Pesanan Pembelian yang dibuat tanpa Permintaan Pembelian tetap berjalan normal mengikuti alur komitmen PO.

<a id="creating-and-approving-requests"></a>
## Membuat dan Menyetujui Permintaan Pembelian

1. Buka **Purchase → Orders → Purchase Requests** lalu klik **+ New**.
2. Periksa **Company** dan **Budget Date**. **Requested By** menunjukkan siapa yang membuat permintaan. Jika Purchase terintegrasi dengan HR, **Department** otomatis terisi sesuai data karyawan pembuat permintaan di perusahaan tersebut. Anda dapat mengubah departemen selama permintaan masih berupa draf. Jika karyawan kemudian pindah departemen, permintaan sebelumnya tetap mencantumkan departemen semula.
3. Pilih jenis pengadaan pada **Procurement Type**. Pilihannya mencakup aset, barang dagang atau bahan baku, dan jasa. Isi produk, jumlah, dan estimasi harga satuan pada setiap baris.
   * **Vendor** otomatis terisi dengan pemasok dari pembelian terakhir produk tersebut yang sudah dikonfirmasi di perusahaan yang sama. Anda dapat mengganti atau mengosongkannya.
   * Jika kontrol anggaran aktif, pilih **Budget Line** untuk mewajibkan pencadangan dana pada baris itu. Periksa periode anggaran, pusat biaya atau distribusi analitik, dan aset CIP jika proyek masih dalam pembangunan. Jika tidak ada dana yang dicadangkan pada baris pilihan, persetujuan gagal dan pesan menjelaskan akun atau pengaturan yang tidak sesuai. Kontrol anggaran lain tetap berlaku.
4. Ajukan permintaan untuk persetujuan. Selama masih berstatus **Draft**, belum ada dana anggaran yang terpakai.
5. Begitu penyetuju berwenang menyetujui permintaan tersebut, ERPForAll otomatis memeriksa baris anggaran yang cocok dan membuat **Budget Reservation** sebesar estimasi yang disetujui:
   * **Mode Informasi**: Mencatat saldo tercadang tanpa memblokir transaksi.
   * **Mode Peringatan**: Menampilkan peringatan saat melewati ambang batas sambil tetap mengizinkan proses berlanjut.
   * **Mode Blokir Penuh (Hard-Stop)**: Menolak persetujuan yang melebihi batas anggaran kecuali operator memiliki wewenang pengecualian anggaran.

![Daftar Purchase Requests menampilkan permintaan pembelian antar-departemen lengkap dengan tanggal anggaran, saran pemasok, perusahaan, dan status persetujuan.](../../../assets/user-manual/purchasing/purchase-requests.webp)

<a id="converting-to-orders-and-bills"></a>
## Mengonversi Permintaan ke Pesanan Pembelian dan Tagihan Pemasok

1. Pada permintaan yang sudah disetujui, klik **Create RFQ**. Hapus centang **Quote** pada baris yang ingin dilewati. Pilih **Vendor** di bagian atas untuk semua baris yang dicentang. Kosongkan jika ingin memakai pemasok per baris. Kurangi **Qty to Quote** untuk meminta penawaran sebagian. Buka kembali **Create RFQ** untuk memilih pemasok lain bagi barang atau kuantitas yang tersisa.
2. Klik **Create or Update RFQs**. Untuk setiap pemasok, ERPForAll menambahkan barang atau jasa ke RFQ terbaru yang masih berupa draf atau sudah dikirim, dengan perusahaan dan mata uang yang sama. Jika belum ada RFQ yang sesuai, sistem membuat RFQ baru. Saat memeriksa sisa kebutuhan, perhitungkan juga jumlah yang sudah tercantum pada RFQ pemasok tersebut.
3. Klik **RFQs / Purchase Orders** pada permintaan pembelian untuk meninjau dokumen terkait. Setiap baris menampilkan RFQ dan PO terkait, **RFQ Qty**, **PO Qty**, serta **Remaining Qty**. Anda dapat meminta penawaran dari beberapa pemasok untuk kebutuhan yang sama. Hanya pesanan yang sudah dikonfirmasi yang mengurangi sisa kebutuhan dan mengubah cadangan anggaran menjadi komitmen.

Saat tim pembelian mengonversi jumlah permintaan yang disetujui menjadi **Purchase Order** terkonfirmasi lalu memposting **Vendor Bill** terkait, saldo anggaran berpindah secara bertahap dalam mata uang perusahaan anggaran tersebut:

| Peristiwa | Reserved (PR) | Committed (PO) | Actual | Tersedia (dari anggaran 120.000) |
| --- | ---: | ---: | ---: | ---: |
| Draf permintaan (10 unit × 10.000) | 0 | 0 | 0 | 120.000 |
| Persetujuan permintaan | 100.000 | 0 | 0 | 20.000 |
| Permintaan penawaran ke tiga pemasok | 100.000 | 0 | 0 | 20.000 |
| Konfirmasi PO untuk 4 unit seharga 12.000 | 60.000 | 48.000 | 0 | 12.000 |
| Posting Tagihan Pemasok untuk 2 unit | 60.000 | 24.000 | 24.000 | 12.000 |
| Kembalikan Tagihan Pemasok ke draf | 60.000 | 48.000 | 0 | 12.000 |

* **Konversi Parsial & Selisih Harga**: Mengonfirmasi PO hanya melepaskan estimasi awal sesuai jumlah yang dikonversi dan mencatat nilai pesanan sebagai komitmen PO. Hanya kenaikan harga bersih yang mengurangi sisa anggaran tersedia.
* **Akun anggaran** mengikuti akun tagihan pemasok. Sistem memeriksa akun produk, kategori produk, akun beban bawaan perusahaan, lalu jurnal pembelian. Atur akun beban produk atau kategorinya agar baris anggaran dengan akun atau kelompok akun tertentu mencakup pembelian ini.
* **Pesanan setelah akhir tahun** tetap memakai **Budget Date** permintaan jika permintaan tersebut menetapkan baris anggaran. Nilai komitmen mengikuti baris tujuan pemindahan cadangan atau tetap pada baris semula jika cadangan tidak dipindahkan.
* **Tagihan di bawah harga pesanan**. Setelah tagihan yang diposting mencakup seluruh kuantitas pesanan, komitmen ditutup dan selisihnya tersedia kembali.
* **Pembatalan & Penutupan**: Membatalkan PO yang belum ditagih akan membuka kembali jumlah terkonversi pada permintaan yang masih terbuka. Menutup Permintaan Pembelian langsung melepaskan sisa cadangan yang belum terpakai tanpa mengubah komitmen PO dan tagihan yang sudah terposting.
* **Posting & Pembalikan Tagihan**: Memposting atau membalik Tagihan Pemasok terkait memindahkan saldo secara tepat antara **Committed (PO)** dan **Actual** tanpa menciptakan pencadangan ganda.

<a id="budget-availability-and-drilldown"></a>
## Merekonsiliasi Ketersediaan Anggaran dan Penelusuran Dokumen Sumber

Sisa ketersediaan anggaran selalu dihitung sebagai **Dana Dirilis − Reserved (PR) − Committed (PO) − Actual**.

1. Buka **Accounting → Reporting → Budget Availability Control** lalu perluas anggaran yang ingin diperiksa.
2. Klik kolom saldo mana pun pada baris anggaran untuk menelusuri dokumen sumbernya secara langsung (mengikuti hak akses catatan dan perusahaan):
   * **Reserved (PR)**: Membuka catatan `account.budget.reservation` dari Permintaan Pembelian yang disetujui.
   * **Committed (PO)**: Membuka sisa catatan `account.budget.commitment` dari Pesanan Pembelian terkonfirmasi.
   * **Actual**: Membuka pos jurnal atau pos analitik terposting yang cocok dengan dimensi dan periode baris anggaran tersebut.
   * **Revisions**: Membuka baris amandemen anggaran yang telah disetujui untuk baris anggaran tersebut.

<a id="troubleshooting"></a>
## Mengatasi Kendala Permintaan Pembelian

* **Persetujuan Diblokir Kontrol Anggaran**: Periksa **Accounting → Reporting → Budget Availability Control** pada **Budget Date** dan pusat biaya permintaan. Kurangi estimasi biaya, ajukan amandemen anggaran, atau libatkan pemegang wewenang pengecualian anggaran.
* **"The selected budget line did not reserve funds"**. Ikuti penjelasan pada pesan. Biasanya akun beban produk berbeda dari akun baris anggaran atau berada di luar kelompok akunnya.
* **"The order cannot use the budget line of its purchase request"**. Pusat biaya atau akun produk berubah setelah persetujuan, atau anggaran ditutup sebelum konfirmasi pesanan. Koreksi baris terkait atau minta tim akuntansi memeriksa anggaran. Jika perlu, tutup permintaan dan setujui permintaan baru dengan baris anggaran aktif.
* **Saldo Reserved Masih Tampil Setelah Pengadaan Selesai**: Buka **Purchase Request** terkait lalu tutup permintaan agar sisa estimasi yang tidak dikonversi dikembalikan ke saldo tersedia.
* **Baris Anggaran Tidak Cocok dengan Permintaan**: Pastikan **Budget Date** permintaan berada dalam rentang tanggal anggaran yang sudah dirilis serta akun dan dimensi analitik baris cocok dengan pengaturan anggaran.
