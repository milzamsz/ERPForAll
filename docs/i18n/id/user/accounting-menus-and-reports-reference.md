---
schema: 1
id: user/accounting-menus-and-reports-reference
title: "Referensi Lengkap Menu, Konfigurasi, dan Laporan Akuntansi"
description: "Direktori referensi lengkap mencakup seluruh menu, layar konfigurasi, alat controlling, konsolidasi, serta ke-17 laporan keuangan dan manajemen pada aplikasi Akuntansi ERPForAll."
audience: "functional"
kind: "reference"
module: "account"
version: "next"
lang: "id"
source_hash: "55a0600244a6c6749e8ae12c7679b08e6d0787b6a1fb025c4c5fd166f61eb795"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Referensi Lengkap Menu, Konfigurasi, dan Laporan Akuntansi

Referensi ini mendokumentasikan **seluruh menu, perangkat buku besar, tabel konfigurasi, dan laporan keuangan** pada aplikasi **Accounting** ERPForAll agar akuntan, controller, dan administrator dapat menemukan setiap layar dengan cepat.

<a id="dashboard-and-ar-ap"></a>
## Dasbor, Pelanggan (Piutang/AR), dan Pemasok (Utang/AP)

| Jalur Menu | Fungsi | Peran Umum |
| --- | --- | --- |
| **Accounting → Dashboard** | Kartu jurnal berisi ringkasan Faktur Pelanggan, Tagihan Pemasok, Bank, dan Kas beserta tombol aksi cepat | Accounting Read-Only+ |
| **Customers → Invoices** | Menyusun, memposting, mencetak, dan melunasi faktur pelanggan (`INV/...`) | Billing / Accountant |
| **Customers → Payments** | Mencatat penerimaan kas/bank pelanggan mandiri atau memeriksa pembayaran tertaut faktur (`PBNK1/...`) | Billing / Accountant |
| **Customers → Batch Payments** | Mengelompokkan beberapa pembayaran pelanggan dari satu jurnal ke satu slip setoran bank | Accountant |
| **Customers → Credit Notes** | Menerbitkan nota kredit / pembalikan faktur pelanggan sebagian atau penuh (`RINV/...`) | Billing / Accountant |
| **Customers → Follow-up Reports** | Memantau piutang jatuh tempo per tingkat penagihan (Follow-up Level) | Accountant |
| **Vendors → Bills** | Mencatat, mencocokkan 3 arah, dan memposting tagihan pemasok (`BILL/...`) | Billing / Accountant |
| **Vendors → Payments** | Mencatat pembayaran keluar ke pemasok atau memeriksa pembayaran tertaut tagihan | Billing / Accountant |
| **Vendors → Batch Payments** | Menggabungkan beberapa pembayaran pemasok dalam satu batch transfer bank | Accountant |
| **Vendors → Refunds** | Mencatat nota retur / kredit dari pemasok (`RBILL/...`) | Billing / Accountant |

<a id="more-accounting-menu"></a>
## Operasi Akuntansi (`Accounting → More → Accounting`)

| Jalur Menu | Sakelar Fitur / Cakupan | Fungsi |
| --- | --- | --- |
| **Journal Entries** | Akuntansi Inti | Membuat, memposting, dan membalik jurnal pencatatan ganda manual maupun otomatis (`GEN/...`, `INV/...`, `BILL/...`, `BNK1/...`) |
| **Journal Items** | Akuntansi Inti | Register baris buku besar rinci (`account.move.line`) dengan filter akun, mitra, tanggal, pajak, dan rekonsiliasi |
| **Bank Statements** | Akuntansi Inti | Impor CSV atau pencatatan manual rekening koran bank/kas beserta saldo awal, terhitung, dan saldo akhir |
| **Bank Reconciliation** | Akuntansi Inti | Antrean baris bank belum terekon (`To Reconcile`) untuk dicocokkan dengan faktur/tagihan terbuka atau akun lawan |
| **Analytic Items** | Sakelar Controlling | Baris biaya/pendapatan yang diberi tag Cost Center, Profit Center, atau Proyek |
| **Cost Allocation Runs** | Sakelar Controlling | Menjalankan dan memposting alokasi overhead berkala berbasis SKF atau persentase antar pusat biaya |
| **Budgets** | Sakelar Budgeting & AVC | Mengelola anggaran tahunan, baris rencana, revisi disetujui, serta saldo AVC langsung (`Released`, `Committed`, `Actual`, `Available`) |
| **Budget Amendments** | Sakelar Budgeting & AVC | Alur kerja audit untuk suplemen, pengembalian, atau transfer anggaran tengah tahun (`Draft → Approved & Applied`) |
| **Budget Commitments** | Sakelar Budgeting & AVC | Melihat komitmen anggaran aktif dari Pesanan Pembelian (PO) yang sudah mengurangi sisa anggaran sebelum penagihan |
| **Assets & CIP** | Sakelar Fixed Assets & CIP | Mendaftarkan Aset Tetap dan proyek Aset Dalam Penyelesaian (CIP), menghitung jadwal penyusutan, dan memposting jurnalnya |
| **CIP Settlements** | Sakelar Fixed Assets & CIP | Mengapitalisasi akumulasi biaya CIP (sebagian atau penuh) menjadi Aset Tetap siap pakai dengan jurnal otomatis |
| **Depreciation Runs** | Sakelar Fixed Assets & CIP | Memposting massal seluruh baris penyusutan jatuh tempo lintas aset aktif hingga tanggal batas tertentu |
| **Recurring & Deferred** | Akuntansi Inti | Mengelola template jurnal berulang, amortisasi biaya dibayar di muka, dan pengakuan pendapatan tangguhan |

![Cost Allocation Run yang sudah diposting mendistribusikan overhead IT Shared Services ($5,250.00) ke Manufacturing Plant A dan Commercial Sales berdasarkan pemicu SKF.](../../../assets/user-manual/accounting/cost-allocation-run.webp)

<a id="all-17-reports"></a>
## Seluruh 17 Laporan Akuntansi (`Accounting → More → Reporting`)

<a id="statutory-reports"></a>
### Laporan Keuangan Statutori dan Buku Besar

| Laporan | Isi Utama | Kontrol & Ekspor |
| --- | --- | --- |
| **Executive Summary** | Ringkasan cepat Kas/Bank, Piutang, Utang, Pendapatan Periode, Beban Periode, dan Laba Bersih | Periode, Perbandingan, PDF/XLSX |
| **Posted Journal Activity** | Daftar kronologis seluruh baris jurnal terposting lintas jurnal untuk audit transaksi cepat | Pencarian, Group By, Filter |
| **Account Movements** | Rincian mutasi debit/kredit dikelompokkan per akun statutori | Periode, Filter Akun |
| **Trial Balance (Neraca Saldo)** | Saldo awal, mutasi Debit/Kredit periode, dan saldo akhir tiap akun aktif (memastikan Total Debit = Total Kredit) | Periode, Sembunyikan Nol, PDF/XLSX |
| **Balance Sheet (Neraca)** | Posisi kumulatif Aset, Liabilitas, dan Ekuitas per tanggal snapshot | Tanggal Snapshot, Perbandingan, Unfold all, Drill-down, PDF/XLSX |
| **Profit and Loss (Laba Rugi)** | Pendapatan usaha, HPP, beban operasional, dan laba bersih selama periode | Periode, Perbandingan, Unfold all, Drill-down, PDF/XLSX |
| **General Ledger (Buku Besar)** | Rincian transaksi per akun lengkap dengan saldo berjalan dan drill-down `Records behind` | Saldo awal tahun fiskal, Unfold, Show more, PDF/XLSX |
| **Cash Flow Statement (Arus Kas)** | Arus kas Operasi, Investasi, dan Pendanaan yang cocok dari kas awal hingga kas akhir | Satu perusahaan, Periode, PDF/XLSX |
| **Partner Ledger** | Mutasi piutang/utang dan saldo bersih dikelompokkan per Pelanggan dan Pemasok | Periode, Buka mitra, Drill-down, PDF/XLSX |
| **Aged Receivable** | Piutang pelanggan terbuka berdasarkan umur keterlambatan (kelompok bawaan `At Date`, `1–30`, `31–60`, `61–90`, `91–120`, `Older`) | Tanggal acuan, Drill-down, PDF/XLSX |
| **Aged Payable** | Utang pemasok terbuka berdasarkan umur jatuh tempo untuk penjadwalan pembayaran AP | Tanggal acuan, Drill-down, PDF/XLSX |
| **Tax Report** | Pajak keluaran penjualan, pajak masukan pembelian, dan pajak neto terutang per kode pajak | Periode, Rincian grid pajak, PDF/XLSX |
| **Invoice Analysis** | Tampilan interaktif **List**, **Pivot**, dan **Graph** serta ringkasan Faktur Pelanggan, Nota Kredit, Tagihan Pemasok, dan Retur (`Untaxed`, `Tax`, `Total`) | Pengalih Pivot/Graph, Periode, Cakupan perusahaan, PDF/XLSX |

Pada **Aged Receivable** dan **Aged Payable**, pilih tanggal acuan di masa lalu lalu buka rincian mitra untuk melihat saldo terbuka setelah pembayaran yang sudah dicocokkan hingga tanggal tersebut. Saat dibuka, baris jurnal sumber menampilkan saldo terkini. Laporan historis memerlukan catatan pencocokan bertanggal yang andal dalam mata uang perusahaan. Sistem menolak tanggal sebelum awal cakupan data, baris mata uang asing yang belum didukung, dan pencocokan ambigu.

![Trial Balance memastikan keseimbangan total Debit dan Kredit pada seluruh akun statutori.](../../../assets/user-manual/accounting/trial-balance.webp)

![Partner Ledger merangkum debit, kredit, dan saldo terbuka bersih per pelanggan dan pemasok.](../../../assets/user-manual/accounting/partner-ledger.webp)

![Tax Report merekonsiliasi Pajak Penjualan, Pajak Pembelian, dan Pajak Neto Terutang untuk pelaporan periode.](../../../assets/user-manual/accounting/tax-report.webp)

![Executive Summary merangkum Kas/Bank, Piutang, Utang, Pendapatan, Beban, dan Laba Bersih dalam satu lembar manajemen.](../../../assets/user-manual/accounting/executive-summary.webp)

<a id="management-reports"></a>
### Laporan Controlling, Aset, dan Anggaran

| Laporan | Sakelar Fitur | Isi Utama |
| --- | --- | --- |
| **Primary Assignment Report** | Controlling | Pendapatan dan biaya per dimensi analitik dan pusat biaya atau laba |
| **Cost Center Performance** | Controlling + Budgets | Membandingkan biaya aktual dan komitmen dengan seluruh anggaran yang dirilis untuk setiap periode anggaran yang beririsan. Penjualan tidak menambah **Available**. Pilih seluruh periode anggaran untuk memeriksa sisa saldo. |
| **Asset & CIP History Sheet** | Fixed Assets & CIP | Daftar mutasi nilai perolehan, penambahan/kapitalisasi CIP, akumulasi penyusutan, dan nilai buku bersih lengkap dengan unfold dan ekspor |
| **Budget Availability Control** | Budgeting & AVC | Tabel anggaran langsung seluruh perusahaan menampilkan **Original**, **Revisions**, **Released**, **Committed**, **Actual**, **Available**, dan **Util %** |

![Cost Center Performance membandingkan realisasi biaya, komitmen, anggaran dirilis, dan sisa ketersediaan per unit organisasi.](../../../assets/user-manual/accounting/cost-center-performance.webp)

<a id="consolidation-menus"></a>
## Konsolidasi Multi-Perusahaan (`Accounting → More → Consolidation`)

Tersedia saat **Group Consolidation** aktif pada Pengaturan Akuntansi:

| Jalur Menu | Fungsi |
| --- | --- |
| **Consolidation Groups** | Mengatur entitas induk/anak, % kepemilikan, metode konsolidasi (*Full*, *Proportional*, *Equity*), dan pemetaan **Group FS Chart** |
| **Consolidation Runs** | Menjalankan konsolidasi periode dengan penjabaran kurs otomatis (CTA), eliminasi IC, pemisahan NCI, dan verifikasi selisih `$0.00` |
| **Consolidated Balance Sheet** | Neraca Grup setelah penjabaran kurs, eliminasi antarperusahaan, dan NCI *(ubah filter Period ke **This year** atau rentang run)* |
| **Consolidated Profit & Loss** | Laba Rugi Grup menggabungkan pendapatan, beban, dan laba bersih induk serta NCI |
| **IC Reconciliation Matrix** | Matriks lintas entitas membandingkan saldo antarperusahaan untuk setiap pasangan anak perusahaan |

<a id="configuration-menus"></a>
## Konfigurasi Lengkap Akuntansi (`Accounting → More → Configuration`)

| Jalur Menu | Fungsi |
| --- | --- |
| **Settings** | Mengaktifkan/menonaktifkan fitur enterprise (*Controlling*, *Budgeting & AVC*, *Fixed Assets & CIP*, *Group Consolidation*), tanggal kunci, pajak bawaan, dan mata uang |
| **Chart of Accounts** | Mengatur kode akun buku besar, tipe akun, mata uang, dan tanda rekonsiliasi |
| **Account Tags** | Memberi tag akun untuk klasifikasi Arus Kas, grid pajak, atau rumus laporan dinamis |
| **Journals** | Mengatur jurnal Sales, Purchase, Bank, Cash, dan Miscellaneous beserta akun bawaan dan nomor urut |
| **Fiscal Periods** | Meninjau periode akuntansi per tahun buku dan apakah sudah ditutup oleh tanggal kunci |
| **Ledgers** | Mengatur buku besar wajib dan buku pelaporan manajemen paralel, misalnya `Management Reporting`. Pilih buku besar jurnal sebelum entri pertama. Jurnal yang memiliki entri terposting tetap di buku besarnya |
| **Taxes** & **Tax groups** | Mengelola aturan PPN/PPh persentase atau nominal tetap beserta pengelompokannya di faktur |
| **Exchange Rates** | Memasukkan kurs biasa (spot) perusahaan untuk dokumen, pembayaran dan pengeluaran bermata uang asing. Menu ini hanya terlihat oleh manajer akuntansi |
| **Tax Exchange Rates** | Memasukkan kurs yang diterbitkan otoritas pajak, untuk pajak yang dihitung dengan kurs pajak |
| **Fiscal Positions** | Memetakan pajak dan akun domestik ke ekspor, bebas pajak, atau aturan regional |
| **Payment Terms** | Mengatur ketentuan jatuh tempo dan jadwal cicilan bertahap |
| **Follow-up Levels** | Mengatur tahapan pengingat keterlambatan (misalnya `First Reminder` 15h, `Second Reminder` 30h, `Final Notice` 60h) |
| **Cash Roundings** | Mengatur presisi pembulatan tunai/faktur, strategi, serta akun selisih pembulatan |
| **Incoterms** | Syarat penyerahan perdagangan internasional standar (`EXW`, `FCA`, `FOB`, `CIF`, `DDP`, dsb.) |
| **Asset Classes** | Mendefinisikan kelas Aset Tetap / CIP beserta akun aset, akumulasi penyusutan, beban penyusutan, dan metode default |
| **Analytic Dimensions** | Mendefinisikan dimensi analitik multi-sumbu (misalnya `Departments`, `Projects`) |
| **Budget Control Profiles** | Mengatur ambang peringatan dan blokir AVC (misalnya `80% Warn / 100% Block`) |
| **Cost & Profit Centers** | Mengelola pusat biaya departemen dan pusat laba komersial |
| **Analytic Assignment Rules** | Menentukan pembagian analitik atau pusat biaya secara otomatis berdasarkan awalan kode akun, mitra atau produk |
| **Statistical Key Figures** | Mengelola pemicu alokasi non-keuangan (misalnya `Employee Headcount (FTE)` atau luas area) |
| **Cost Allocation Cycles** | Mendefinisikan siklus alokasi overhead berulang dari pusat biaya pengirim ke penerima lewat SKF atau persentase tetap |

Lihat studi kasus langkah demi langkah di [Contoh Full Cycle Akuntansi](accounting-full-cycle-example.md) dan [Contoh Full Cycle Budget Control (AVC), Controlling & Depresiasi](accounting-budget-depreciation-full-cycle-example.md).
