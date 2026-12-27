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
source_hash: "842251cb51e819f282b10d0b40cd60e47a5009f244fd832ee26003eb8f28acd2"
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
* Setiap laporan akuntansi mencakup satu perusahaan. Gunakan [konsolidasi beberapa perusahaan](accounting-consolidation.md) untuk laporan grup.

<a id="navigate-and-scope"></a>
## Daftar Laporan dan Filter Cakupan

Buka **Accounting → More → Reporting** untuk mengakses seluruh laporan keuangan dan operasional:

| Laporan | Kegunaan |
| --- | --- |
| **Balance Sheet (Neraca)** | Posisi aset, liabilitas, dan ekuitas pada tanggal acuan. **Current Year Earnings** dihitung sejak hari pertama tahun buku perusahaan. **Previous Years Unallocated Earnings** menampilkan hasil tahun sebelumnya yang masih tercatat pada akun pendapatan dan beban. |
| **Profit and Loss (Laba Rugi)** | Pendapatan, HPP, Beban Operasional, dan Laba Bersih selama periode tertentu |
| **General Ledger (Buku Besar)** | Riwayat debit, kredit, dan saldo berjalan untuk setiap akun |
| **Trial Balance (Neraca Saldo)** | Saldo awal, mutasi debit/kredit periode, dan saldo akhir seluruh akun |
| **Cash Flow Statement (Arus Kas)** | Arus kas operasi, investasi, dan pendanaan yang cocok dengan saldo Kas & Bank |
| **Partner Ledger (Buku Pembantu Mitra)** | Rincian piutang dan utang dikelompokkan per pelanggan dan pemasok |
| **Aged Receivable / Aged Payable** | Saldo piutang dan utang terbuka dikelompokkan berdasarkan umur jatuh tempo |
| **Tax Report (Laporan Pajak)** | Buka **Sales Tax Base** atau **Purchase Tax Base** untuk melihat dasar pengenaan tiap pajak, termasuk tarif nol. Baris yang dikenai dua pajak muncul di keduanya dan hanya dihitung sekali dalam total dasar pengenaan. **Net Tax by Group** memisahkan PPN dari pajak lain. |
| **Executive Summary** | Ringkasan KPI keuangan utama (kas, profitabilitas, rasio neraca) |
| **Invoice Analysis / Posted Journal Activity** | Analisis pivot, grafik, dan daftar faktur serta aktivitas jurnal |

Gunakan bilah filter di bagian atas laporan untuk menyaring tampilan:

* Pilih perusahaan yang dilaporkan di **Companies**.
* **Period**: Pilih preset (*This month*, *Last month*, *This quarter*, *This year*, *Today*) atau tentukan rentang tanggal **Custom**. Pada laporan keuangan dan buku besar, **This fiscal year** dan **Last fiscal year** mengikuti tanggal tutup tahun fiskal perusahaan induk dari perusahaan yang dipilih. Preset bulan dan triwulan mengikuti kalender.
* **Compare**: Tambahkan kolom perbandingan periode sebelumnya atau periode sama tahun lalu untuk melihat varians berdampingan.
* Jika tersedia buku besar paralel, General Ledger, Trial Balance, Balance Sheet dan Profit and Loss menggunakan **Statutory** saat dibuka. Pilih **Statutory +** nama buku besar untuk menyertakan buku tersebut dalam total, rincian jurnal dan ekspor. Kosongkan **Ledger** pada jurnal untuk pencatatan resmi. Buku besar jurnal tidak dapat diganti setelah posting.
* **Options**: Aktifkan **Unfold all lines** untuk membuka seluruh level akun, **Hide lines at zero** untuk menyembunyikan akun bersaldo nol, atau **Use fiscal-year opening** pada General Ledger.

![Neraca yang dibuka penuh dengan Unfold all lines serta kolom perbandingan periode sebelumnya.](../../../assets/user-manual/accounting/balance-sheet.webp)

![Laporan Laba Rugi membandingkan pendapatan, beban, dan laba bersih periode berjalan terhadap periode sebelumnya.](../../../assets/user-manual/accounting/profit-and-loss.webp)

<a id="read-and-drill"></a>
## Menavigasi Hierarki dan Melakukan Drill-Down

1. **Buka / Lipat Bagian**: Klik ikon panah di samping nama bagian atau akun (atau tekan tombol panah **Kanan** / **Kiri**) untuk membuka sub-baris.
2. **Muat Baris Tambahan**: Pada akun dengan banyak mutasi, klik **Show more** untuk memuat halaman berikutnya; baris yang dimuat tetap terbawa saat ekspor atau kembali lewat breadcrumb.
3. Klik nominal yang memiliki tautan atau pilih **Records behind** untuk meninjau baris jurnal sumber. Tanda positif atau negatif pada pendapatan dan ekuitas dapat berlawanan dengan tanda saldo yang diposting. Untuk total atau rasio dari beberapa baris, buka masing-masing nominal pembentuknya.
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
4. Saat baris **Show more** terlihat, klik **XLSX, all rows** untuk mengunduh semua baris akun yang diperluas, misalnya seluruh General Ledger setelah **Unfold all**. Jika jumlah baris melebihi batas ekspor (bawaan 50.000), pilih periode lebih singkat atau tutup rincian beberapa akun.

<a id="failure-and-recovery"></a>
## Mengatasi Kendala Laporan

* **Penyaringan Baris Nol yang Bersih**: Mengaktifkan **Hide lines at zero** pada Neraca dan Laba Rugi otomatis menyembunyikan baris serta bagian bersaldo nol dengan bersih baik saat terlipat maupun dibuka.
* **Invoice Analysis Interaktif**: Buka **Invoice Analysis** lalu gunakan pengalih tampilan di kanan atas untuk beralih antara tampilan **List**, **Pivot**, dan **Graph** guna analisis per pelanggan, pemasok, atau periode.
* **Batas Baris Layar Tercapai**: Lipat bagian besar yang tidak diperlukan sebelum membuka bagian lain atau mengekspor. Administrator dapat menaikkan batas di **Settings → Technical → Reporting → Dynamic Reports**.
* **Transaksi Terbaru Belum Muncul**: Pastikan faktur, tagihan, atau jurnal terkait sudah berstatus **Posted** (bukan *Draft*) dan berada dalam rentang tanggal serta cakupan perusahaan yang dipilih.
