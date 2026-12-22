---
schema: 1
id: user/operations-guide
title: "Panduan Pengguna ERPForAll: Operasi Harian"
description: "Mulai dari sini untuk menavigasi ERPForAll secara menyeluruh dari Akuntansi, Pembelian, Inventaris, Penjualan, Point of Sale, Manajemen Proyek, SDM, hingga administrasi ruang kerja."
audience: "functional"
kind: "task"
module: "base"
version: "next"
lang: "id"
source_hash: "af9927713abf04b498013b8458e4b7f1732a31155d9831f25d0a6d77db346e94"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Panduan Pengguna ERPForAll: Operasi Harian

Selamat datang di Panduan Pengguna ERPForAll. Setiap bab dalam manual ini disusun berdasarkan alur kerja nyata yang telah diuji menyeluruh di modul Akuntansi, Pembelian, Inventaris, Penjualan, Point of Sale, Manajemen Proyek, SDM, dan pengaturan ruang kerja. Sebelum membuat atau memposting transaksi, pastikan perusahaan aktif pada pemilih perusahaan di pojok kanan atas sudah sesuai.

![Pemilih Aplikasi ERPForAll memberikan akses satu klik ke seluruh aplikasi bisnis yang terpasang.](../../../assets/user-manual/getting-started/app-switcher.webp)

<a id="working-in-a-list"></a>
## Bekerja di daftar

Tekan Tab hingga fokus berada pada satu catatan, lalu gunakan tombol panah untuk berpindah antarsel dan antarhalaman. Enter membuka catatan. Ctrl+Enter atau Cmd+Enter membuka catatan dari menu biasa di tab baru. Gunakan tombol Kembali untuk kembali ke daftar. Tombol halaman tetap tersedia. Pilihan di halaman aktif tetap tersimpan saat menggulir dan dihapus saat berganti halaman atau memfilter.

Pilih judul kolom untuk mengurutkan. Tombol pencarian di sebelah judul menambahkan filter ke bilah pencarian. Rentang tanggal mencakup hari awal dan akhir dalam zona waktu Anda. Gunakan pemisah angka seperti biasa untuk nilai uang. Klik × untuk menghapus filter.

Pada sel yang menampilkan **Edit**, pilih tombol itu atau tekan F2. Misalnya, ubah tanggal kedaluwarsa penawaran draf atau referensi pemasok pada RFQ. Saat menyimpan, sistem memeriksa catatan seperti di formulir. Perbaiki isian yang ditolak di sel tersebut atau tekan Escape untuk membatalkan.

Seret judul kolom atau fokuskan judul dan tekan Ctrl+Shift+Kiri atau Kanan untuk mengubah urutan kolom. Kolom pengenal tetap di tempatnya. Di **Favorites**, centang **Include columns and sort** saat menyimpan pencarian untuk menyimpan tata letak, filter, urutan, dan pengelompokan sekaligus. Hapus penanda favorit untuk kembali ke tata letak biasa. Pada kolom pengguna, filter **Assigned to me (@me)** mengikuti pengguna yang membuka favorit dan perusahaan aktifnya.

Buka panah di sebelah kotak centang baris atau tekan Shift+F10 pada sel. Kelompok Actions dan Print berlaku untuk catatan tersebut, atau untuk semua catatan yang dipilih jika baris itu dicentang. Tekan Escape untuk menutup menu.

<a id="choose-workflow"></a>
## Pilih Alur Kerja Anda

| Area Bisnis | Yang Dapat Dilakukan | Bab Manual |
| --- | --- | --- |
| **Akuntansi & Keuangan** | Mengatur Bagan Akun (Chart of Accounts), jurnal, pajak, periode fiskal, dan entri jurnal manual | [Pengaturan Akuntansi & Buku Besar](accounting-setup-and-ledger.md) |
| **Akuntansi & Keuangan** | Membuat faktur pelanggan, tagihan pemasok, pembayaran parsial/penuh, nota kredit, pembayaran massal, dan penagihan | [Faktur, Tagihan, dan Pembayaran](record-and-settle-invoices.md) |
| **Akuntansi & Keuangan** | Mengimpor atau mencatat rekening koran dan merekonsiliasi baris kas/bank | [Rekening Koran & Rekonsiliasi Bank](accounting-bank-reconciliation.md) |
| **Akuntansi & Keuangan** | Menjalankan Neraca, Laba Rugi, Buku Besar, Arus Kas, Umur Piutang/Utang, drill-down, dan ekspor PDF/XLSX | [Laporan Keuangan & Pelaporan](read-financial-reports.md) |
| **Akuntansi & Keuangan** | Mengelola Pusat Biaya (Cost Center), alokasi SKF, Anggaran dengan AVC real-time, serta Aset Tetap & CIP | [Controlling, Anggaran & Aset Tetap](accounting-controlling-budgets-assets.md) |
| **Akuntansi & Keuangan** | Menjalankan konsolidasi grup multi-perusahaan lengkap dengan selisih kurs (CTA), eliminasi antarperusahaan, dan NCI | [Konsolidasi Multi-Perusahaan](accounting-consolidation.md) |
| **Akuntansi & Keuangan** | Telusuri seluruh menu Akuntansi, konfigurasi, konsolidasi, dan ke-17 laporan keuangan serta manajemen | [Referensi Lengkap Menu & Laporan Akuntansi](accounting-menus-and-reports-reference.md) |
| **Akuntansi & Keuangan** | Ikuti satu studi kasus Record-to-Report lengkap (jurnal manual, AR/AP, bayar parsial, nota kredit, rekon bank, tutup buku) | [Contoh Full Cycle Akuntansi](accounting-full-cycle-example.md) |
| **Akuntansi & Keuangan** | Ikuti studi kasus Budget AVC (warn 80%, blokir 100%, amandemen), Depreciation Runs, CIP & alokasi SKF | [Contoh Full Cycle Budget Control & Depresiasi](accounting-budget-depreciation-full-cycle-example.md) |
| **Pembelian** | Mengajukan dan menyetujui Permintaan Pembelian, mencadangkan dana anggaran, mengonversi ke PO, dan menelusuri Budget Availability Control | [Permintaan Pembelian & Reservasi Anggaran](purchase-requests-and-budget-reservations.md) |
| **Pembelian** | Membuat RFQ, mengonfirmasi pesanan pembelian, menerima pengiriman parsial dengan backorder, dan mencatat tagihan | [Pembelian dan Penerimaan Barang](buy-and-receive.md) |
| **Pembelian** | Mengelola perjanjian pembelian (blanket order), perbandingan RFQ alternatif, pencocokan 3 arah, dan analitik pembelian | [Perjanjian Pembelian & Kontrol](purchasing-agreements-and-controls.md) |
| **Pembelian** | Ikuti satu studi kasus Procure-to-Pay lengkap: penerimaan parsial, backorder, tagihan 3-way match, pembayaran, dan retur | [Contoh Full Cycle Pembelian](purchasing-full-cycle-example.md) |
| **Inventaris & Gudang** | Memproses penerimaan, pengiriman, backorder, stok opname, scrap, dan aturan pengisian ulang (replenishment) | [Gudang dan Pengisian Ulang](manage-warehouse.md) |
| **Inventaris & Gudang** | Melacak lot, nomor seri, tanggal kedaluwarsa, rute multi-tahap, aturan putaway, dan biaya perolehan (landed cost) | [Pelacakan, Rute & Landed Cost](inventory-traceability-and-routes.md) |
| **Inventaris & Gudang** | Menjalankan pemeriksaan & peringatan kualitas, mengelola kurir, armada kendaraan, serta barcode cetak | [Kontrol Kualitas, Armada & Pengiriman](inventory-quality-and-delivery.md) |
| **Inventaris & Gudang** | Ikuti satu studi kasus gudang ber-lot lengkap: landed cost, quality alert, stok opname, scrap, dan audit Moves History | [Contoh Full Cycle Inventaris](inventory-full-cycle-example.md) |
| **CRM & Penjualan** | Mencatat dan memberi skor prospek dari CRM Overview, mengelola pipeline & prakiraan, serta membuat penawaran | [CRM: Prospek, Pipeline & Prakiraan](crm-leads-and-pipeline.md) |
| **CRM & Penjualan** | Menyusun penawaran dengan template & produk opsional, mengirim barang, menagih faktur, dan menangani retur | [Penawaran & Pemenuhan Pesanan Penjualan](work-with-customers.md) |
| **CRM & Penjualan** | Mengatur daftar harga multi-mata uang, diskon & loyalitas, tim penjualan, margin, dan analitik penjualan | [Daftar Harga, Margin & Analitik Penjualan](sales-pricing-and-analytics.md) |
| **CRM & Penjualan** | Ikuti satu studi kasus Order-to-Cash lengkap: penawaran grosir, pengiriman, pelunasan, retur, dan nota kredit parsial | [Contoh Full Cycle Penjualan](sales-full-cycle-example.md) |
| **Point of Sale & Ritel** | Mengoperasikan mesin kasir, shift, terminal penjualan web, retur, rekonsiliasi kas, dan tinjauan struk luring terlambat | [Point of Sale: Kasir & Terminal](pos-registers-and-terminals.md) |
| **Point of Sale & Ritel** | Mengatur denah lantai, keterisian meja, pesanan bawa pulang, tiket dapur, dan pisah tagihan | [POS Restoran: Meja & Dapur](pos-restaurant-tables-and-kitchen.md) |
| **Point of Sale & Ritel** | Menyusun kampanye promosi, menguji keranjang, mengelola kartu anggota, buku besar poin, kupon, dan penyelesaian jaringan | [Promosi, Kartu Anggota & Kupon](pos-promotions-and-membership.md) |
| **Manajemen Proyek** | Memantau pekerjaan terbuka dan terlambat dari Project Overview, mengatur tahap per proyek, papan Kanban tugas, subtugas, dan kalender tenggat | [Manajemen Proyek & Papan Tugas](project-management-and-tasks.md) |
| **Sumber Daya Manusia (SDM)** | Menjelajahi direktori karyawan, struktur organisasi interaktif, departemen, dan profil karyawan | [Direktori Karyawan & Struktur Organisasi](hr-employees-and-org-chart.md) |
| **Sumber Daya Manusia (SDM)** | Melacak riwayat kontrak kerja, keahlian & sertifikasi, riwayat kerja, serta laporan jumlah karyawan | [Kontrak, Keahlian & Analitik SDM](hr-contracts-skills-and-analytics.md) |
| **Sumber Daya Manusia (SDM)** | Mencatat absensi lewat My Attendance, mengaudit koreksi kehadiran SDM, dan menyusun jadwal shift pada tampilan Calendar dan Gantt | [Absensi & Penjadwalan Shift](hr-attendance-and-shift-scheduling.md) |
| **Persetujuan & Tata Kelola** | Mengatur alur persetujuan bertingkat dan meninjau, menyetujui, atau menolak permintaan di **My approvals** | [Alur Persetujuan Bertingkat & Kotak Masuk](approvals-workflows-and-inbox.md) |
| **Ruang Kerja & Data Master** | Mengatur konfigurasi modul, berganti perusahaan, memakai Discuss & email keluar, aktivitas, kata sandi/SSO, dan Asisten AI | [Pengaturan, Discuss, Email & Asisten AI](configure-your-workspace.md) |
| **Ruang Kerja & Data Master** | Memelihara kontak (List & Kanban), produk (tab Sales/Purchase/Accounting/Inventory), satuan ukur, dan mata uang | [Data Master Kontak & Produk](master-data-contacts-products.md) |
| **Ruang Kerja & Data Master** | Impor data massal dengan template CSV/Excel & uji validasi, serta ekspor daftar tersaring | [Impor & Ekspor Data Terpandu](data-import-and-export.md) |

<a id="follow-one-purchase"></a>
## Siklus Bisnis Terpadu Antar Tim

ERPForAll menghubungkan dokumen operasional langsung ke pergerakan gudang dan jurnal akuntansi sehingga setiap tim bekerja dari sumber data yang sama:

1. **Procure-to-Pay (Pembelian → Inventaris → Akuntansi)**:
   - Tim pembelian membuat Permintaan Penawaran (RFQ) atau memanggil dari Perjanjian Pembelian, membandingkan RFQ alternatif bila perlu, lalu mengonfirmasi Pesanan Pembelian (PO).
   - Tim gudang memvalidasi penerimaan barang (membuat backorder bila barang datang sebagian, atau menjalankan Pemeriksaan Kualitas) dan dapat menambahkan Landed Cost untuk ongkos angkut atau bea masuk.
   - Setelah jumlah diterima tercatat di PO, tim Akuntansi membuat draf Tagihan Pemasok (diperiksa lewat pencocokan 3 arah), mempostingnya, lalu menyelesaikan pembayaran serta rekonsiliasi bank.
2. **Order-to-Cash (Penjualan → Inventaris → Akuntansi)**:
   - Tim penjualan membuat Penawaran dengan Daftar Harga atau Template Penawaran lalu mengonfirmasinya menjadi Pesanan Penjualan (SO).
   - Tim gudang mencadangkan stok tersedia (mengikuti aturan FIFO dan lot/seri) lalu memvalidasi Pengiriman (Delivery Order).
   - Tim Akuntansi menerbitkan Faktur Penjualan (reguler atau uang muka), memposting, mencatat pembayaran parsial/penuh, dan mencocokkan mutasi bank.
3. **Record-to-Report (Akuntansi → Controlling → Konsolidasi)**:
   - Setiap faktur, tagihan, pembayaran, penyusutan aset, dan landed cost yang diposting langsung mengalir ke Buku Besar, Laba Rugi, Neraca, Arus Kas, dan laporan Pusat Biaya.
   - Grup usaha dengan beberapa entitas menjalankan Konsolidasi untuk menyusun laporan keuangan konsolidasian beserta eliminasi antarperusahaan dan selisih penjabaran kurs.

<a id="navigation-tips"></a>
## Tips Navigasi Harian

- **Navigasi Bilah Samping & Dasbor Ringkasan Operasional**: Bilah samping kiri menampilkan ikon semantik di setiap aplikasi dan submenu, tersusun mengikuti alur kerja harian (**Discuss**, **AI Assistant**, **CRM**, **Sales**, **Purchase**, **Inventory**, **Accounting**, **Contacts**, **Catalog**, **Employees**, **Notes**, **Library**, dengan **Settings** di bagian paling bawah). Mengklik aplikasi bisnis langsung membuka dasbor ringkasan operasionalnya (**CRM Overview**, **Sales Overview**, **Purchase Overview**, **Contacts Overview**, **Approvals Overview**, **Accounting Dashboard**, atau **Inventory Overview**).
- **Palet Perintah (Command Palette)**: Tekan `Cmd+K` (macOS) atau `Ctrl+K` (Windows/Linux)—atau buka **Menu Pengguna → Shortcuts**—untuk melompat cepat ke menu atau perintah tertentu.
- **Strip Dasbor Daftar Interaktif**: Tampilan daftar operasional (Quotations, Sales Orders, RFQs, Purchase Orders, Invoices, Transfers, Quality Checks) dilengkapi bilah KPI satu baris dengan kartu ikon berkode warna dan pemilih periode inline (`Last 7 days`, `This month`, dll.). Klik kartu mana saja untuk menyaring tabel seketika, dan klik lagi untuk menghapus filter.
- **Pintasan Discuss & Activities di Bilah Atas**: Klik **Discuss** di header untuk membuka ruang pesan tim secara langsung, atau klik ikon jam (**Activities**) untuk melihat tugas yang belum selesai atau sudah lewat tenggat di seluruh dokumen. Jika Approvals sudah terpasang, pilih **My approvals** di menu yang sama untuk meninjau permintaan.
- **Konteks Perusahaan**: Selalu periksa nama perusahaan aktif di pojok kanan atas sebelum membuat transaksi baru. Pengguna multi-perusahaan dapat memilih satu atau beberapa perusahaan sekaligus.
- **Smart Button & Breadcrumb**: Gunakan tombol statistik di bagian atas form (seperti **Delivery**, **Receipt**, **Invoices**, **Payments**, **Alternatives**, atau **History**) untuk membuka dokumen terkait, lalu klik breadcrumb untuk kembali tanpa kehilangan filter.
