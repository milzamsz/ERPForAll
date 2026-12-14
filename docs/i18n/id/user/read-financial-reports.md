---
schema: 1
id: user/read-financial-reports
title: "Laporan Keuangan: Pernyataan, Drill-Down, dan Ekspor"
description: "Mengatur periode pelaporan dan perbandingan, membaca Neraca, Laba Rugi, Buku Besar, Arus Kas, dan Umur Piutang/Utang, melakukan drill-down ke jurnal, serta ekspor PDF/XLSX."
audience: "functional"
kind: "task"
module: "account_reporting"
version: "next"
lang: "id"
source_hash: "5e8ee84e091bbf6f811f28924cae831587c6bbfdfd0efa6ae1d4c59dcfd1cc36"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Laporan Keuangan: Pernyataan, Drill-Down, dan Ekspor

Laporan keuangan dinamis menyajikan pernyataan multi-tingkat yang interaktif dan dihitung langsung dari baris jurnal terposting. Tim keuangan dapat membandingkan periode, membuka hierarki akun, menelusuri transaksi sumber (drill-down), dan mengekspor laporan ke PDF maupun XLSX.

<a id="before-starting"></a>
## Sebelum Memulai

* **Hak Akses**: Membuka laporan keuangan minimal membutuhkan izin `Accounting Read-Only`. Laporan otomatis mengikuti hak akses perusahaan dan akun Anda.
* **Hanya Entri Terposting**: Laporan standar hanya menjumlahkan jurnal berstatus **Posted** dalam mata uang perusahaan. Entri draf belum memengaruhi saldo sebelum diposting.
* **Konsistensi Mata Uang Multi-Perusahaan**: Bila menggabungkan beberapa perusahaan dalam satu laporan dinamis, pilih entitas dengan mata uang fungsional yang sama (atau gunakan [Konsolidasi Multi-Perusahaan](accounting-consolidation.md) untuk grup lintas mata uang).

<a id="navigate-and-scope"></a>
## Daftar Laporan dan Filter Cakupan

Buka **Accounting → More → Reporting** untuk mengakses seluruh laporan keuangan dan operasional:

| Laporan | Kegunaan |
| --- | --- |
| **Balance Sheet (Neraca)** | Posisi kumulatif Aset, Liabilitas, dan Ekuitas per tanggal tertentu |
| **Profit and Loss (Laba Rugi)** | Pendapatan, HPP, Beban Operasional, dan Laba Bersih selama periode tertentu |
| **General Ledger (Buku Besar)** | Riwayat debit, kredit, dan saldo berjalan untuk setiap akun |
| **Trial Balance (Neraca Saldo)** | Saldo awal, mutasi debit/kredit periode, dan saldo akhir seluruh akun |
| **Cash Flow Statement (Arus Kas)** | Arus kas operasi, investasi, dan pendanaan yang cocok dengan saldo Kas & Bank |
| **Partner Ledger (Buku Pembantu Mitra)** | Rincian piutang dan utang dikelompokkan per pelanggan dan pemasok |
| **Aged Receivable / Aged Payable** | Saldo piutang dan utang terbuka dikelompokkan berdasarkan umur jatuh tempo |
| **Tax Report (Laporan Pajak)** | Dasar pengenaan pajak dan nominal pajak per kode pajak untuk pelaporan |
| **Executive Summary** | Ringkasan KPI keuangan utama (kas, profitabilitas, rasio neraca) |
| **Invoice Analysis / Posted Journal Activity** | Analisis pivot, grafik, dan daftar faktur serta aktivitas jurnal |

Gunakan bilah filter di bagian atas laporan untuk menyaring tampilan:

* **Companies**: Pilih satu atau beberapa perusahaan berwenang (**Cash Flow Statement** dijalankan satu perusahaan pada satu waktu).
* **Period**: Pilih preset (*This month*, *Last month*, *This quarter*, *This year*, *Today*) atau tentukan rentang tanggal **Custom**.
* **Compare**: Tambahkan kolom perbandingan periode sebelumnya atau periode sama tahun lalu untuk melihat varians berdampingan.
* **Options**: Aktifkan **Unfold all lines** untuk membuka seluruh level akun, **Hide lines at zero** untuk menyembunyikan akun bersaldo nol, atau **Use fiscal-year opening** pada General Ledger.

![Neraca yang dibuka penuh dengan Unfold all lines serta kolom perbandingan periode sebelumnya.](../../../assets/user-manual/accounting/balance-sheet.webp)

![Laporan Laba Rugi membandingkan pendapatan, beban, dan laba bersih periode berjalan terhadap periode sebelumnya.](../../../assets/user-manual/accounting/profit-and-loss.webp)

<a id="read-and-drill"></a>
## Menavigasi Hierarki dan Melakukan Drill-Down

1. **Buka / Lipat Bagian**: Klik ikon panah di samping nama bagian atau akun (atau tekan tombol panah **Kanan** / **Kiri**) untuk membuka sub-baris.
2. **Muat Baris Tambahan**: Pada akun dengan banyak mutasi, klik **Show more** untuk memuat halaman berikutnya; baris yang dimuat tetap terbawa saat ekspor atau kembali lewat breadcrumb.
3. **Drill-Down ke Transaksi**: Klik angka mana pun—atau buka menu aksi baris lalu pilih **Records behind**—untuk melompat langsung ke baris jurnal sumber yang membentuk angka tersebut.
4. **Kembali Tanpa Kehilangan Filter**: Klik breadcrumb di pojok kiri atas untuk kembali ke laporan dengan filter, kolom perbandingan, dan baris terbuka tetap utuh.

![Membuka akun di General Ledger menampilkan setiap baris jurnal terposting dengan akses drill-down satu klik.](../../../assets/user-manual/accounting/general-ledger.webp)

![Laporan Aged Receivable mengelompokkan piutang pelanggan terbuka berdasarkan rentang keterlambatan.](../../../assets/user-manual/accounting/aged-receivable.webp)

<a id="cash-flow-classification"></a>
## Memahami Laporan Arus Kas

**Cash Flow Statement** menghitung kas awal, arus kas operasi/investasi/pendanaan, dan kas akhir langsung dari entri terposting pada akun Bank dan Kas:

* **Kas Awal & Akhir**: Kas awal mencerminkan saldo Bank/Kas sebelum hari pertama periode; kas akhir sama dengan kas awal ditambah mutasi kas bersih periode berjalan.
* **Transfer Internal**: Pemindahan dana antar dua akun Bank/Kas perusahaan saling meniadakan (neto nol) sehingga tidak mendistorsi arus kas operasi.
* **Mutasi Belum Terklasifikasi**: Jika akun lawan tidak memiliki tag arus kas atau memiliki tag bertentangan, ERPForAll menampilkannya pada **Unclassified cash movements** agar dapat ditinjau.

![Laporan Arus Kas merekonsiliasi likuiditas awal, arus kas aktivitas, dan saldo akhir bank serta kas.](../../../assets/user-manual/accounting/cash-flow.webp)

<a id="export-and-print"></a>
## Mengekspor ke PDF dan XLSX

1. Atur periode, kolom perbandingan, dan baris yang ingin dibuka, lalu klik **Refresh** bila baru saja ada jurnal yang diposting.
2. Klik **PDF** untuk mengunduh laporan siap cetak, **Print** untuk membuka PDF di tab baru, atau **XLSX** untuk mengunduh lembar kerja spreadsheet bagi kertas kerja audit.
3. Berkas ekspor mencerminkan tampilan aktif di layar, termasuk bagian yang dibuka dan baris tambahan dari **Show more**.

<a id="failure-and-recovery"></a>
## Mengatasi Kendala Laporan

* **Penyaringan Baris Nol yang Bersih**: Mengaktifkan **Hide lines at zero** pada Neraca dan Laba Rugi otomatis menyembunyikan baris serta bagian bersaldo nol dengan bersih baik saat terlipat maupun dibuka.
* **Invoice Analysis Interaktif**: Buka **Invoice Analysis** lalu gunakan pengalih tampilan di kanan atas untuk beralih antara tampilan **List**, **Pivot**, dan **Graph** guna analisis per pelanggan, pemasok, atau periode.
* **Batas Baris Layar Tercapai**: Lipat bagian besar yang tidak diperlukan sebelum membuka bagian lain atau mengekspor. Administrator dapat menaikkan batas di **Settings → Technical → Reporting → Dynamic Reports**.
* **Transaksi Terbaru Belum Muncul**: Pastikan faktur, tagihan, atau jurnal terkait sudah berstatus **Posted** (bukan *Draft*) dan berada dalam rentang tanggal serta cakupan perusahaan yang dipilih.
