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
source_hash: "28ec9e6358bd99ef23bb78a5061a55afa50c7a5a0b264a3fb8d1fbf7f4d883da"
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
2. Lengkapi bagian kepala dokumen: referensi **Request**, **Budget Date**, opsional **Suggested Vendor**, serta pastikan **Company** aktif sudah tepat.
3. Tambahkan satu atau beberapa baris permintaan yang mencantumkan produk atau uraian kebutuhan, jumlah diminta, estimasi harga satuan, serta akun beban/aset atau pusat biaya analitik yang sesuai.
4. Ajukan permintaan untuk persetujuan. Selama masih berstatus **Draft**, belum ada dana anggaran yang terpakai.
5. Begitu penyetuju berwenang menyetujui permintaan tersebut, ERPForAll otomatis memeriksa baris anggaran yang cocok dan membuat **Budget Reservation** sebesar estimasi yang disetujui:
   * **Mode Informasi**: Mencatat saldo tercadang tanpa memblokir transaksi.
   * **Mode Peringatan**: Menampilkan peringatan saat melewati ambang batas sambil tetap mengizinkan proses berlanjut.
   * **Mode Blokir Penuh (Hard-Stop)**: Menolak persetujuan yang melebihi batas anggaran kecuali operator memiliki wewenang pengecualian anggaran.

![Daftar Purchase Requests menampilkan permintaan pembelian antar-departemen lengkap dengan tanggal anggaran, saran pemasok, perusahaan, dan status persetujuan.](../../../assets/user-manual/purchasing/purchase-requests.webp)

<a id="converting-to-orders-and-bills"></a>
## Mengonversi Permintaan ke Pesanan Pembelian dan Tagihan Pemasok

Setelah disetujui, tim pembelian dapat meminta penawaran ke beberapa pemasok maupun membandingkan penawaran alternatif tanpa menyerap anggaran tambahan—draf RFQ, penawaran terkirim, dan perjanjian pembelian tidak dihitung ganda terhadap dana yang telah dicadangkan.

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
* **Saldo Reserved Masih Tampil Setelah Pengadaan Selesai**: Buka **Purchase Request** terkait lalu tutup permintaan agar sisa estimasi yang tidak dikonversi dikembalikan ke saldo tersedia.
* **Baris Anggaran Tidak Cocok dengan Permintaan**: Pastikan **Budget Date** permintaan berada dalam rentang tanggal anggaran yang sudah dirilis serta akun dan dimensi analitik baris cocok dengan pengaturan anggaran.
