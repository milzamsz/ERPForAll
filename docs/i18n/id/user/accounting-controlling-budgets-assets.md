---
schema: 1
id: user/accounting-controlling-budgets-assets
title: "Controlling, Anggaran (AVC), serta Aset Tetap & CIP"
description: "Mengaktifkan fitur keuangan enterprise di Pengaturan Akuntansi, mengelola Cost Center dan alokasi SKF, menerapkan Kontrol Ketersediaan Anggaran (AVC) real-time, serta melacak Aset Tetap dan CIP."
audience: "functional"
kind: "task"
module: "account"
version: "next"
lang: "id"
source_hash: "b27a8db7ed66461808d63bc2e9c04311fd7e3f7109b33ce9654b30b748fc0b87"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Controlling, Anggaran (AVC), serta Aset Tetap & CIP

ERPForAll menyertakan modul akuntansi manajemen dan siklus hidup aset langsung di dalam aplikasi **Accounting**. Aktifkan fitur enterprise yang dibutuhkan pada **Pengaturan Akuntansi** untuk membuka Cost & Profit Center Controlling, Kontrol Ketersediaan Anggaran (AVC) real-time, serta Aset Tetap dan Aset Dalam Penyelesaian (CIP).

<a id="enable-enterprise-finance"></a>
## Mengaktifkan Fitur Keuangan Enterprise

1. Buka **Accounting → More → Configuration → Settings** (periksa cakupan **Current company** maupun **Global settings** sesuai kebutuhan).
2. Aktifkan modul yang digunakan organisasi Anda:
   * **Controlling** — *Cost Center & Profit Center Controlling* (membuka Analytic Plans, Cost & Profit Centers, Default Cost Center Rules, Statistical Key Figures, Cost Allocation Cycles/Runs, dan Cost Center Performance).
   * **Budgeting & AVC** — *Advanced Budgeting & Availability Control (AVC)* (membuka Budget Control Profiles, Budgets, Budget Amendments, Budget Commitments, dan laporan Budget Availability Control).
   * **Fixed Assets & CIP** — *Fixed Assets & Construction in Progress (CIP)* (membuka Asset Classes, Assets & CIP, CIP Settlements, dan Depreciation Runs).
   * **Group Consolidation** — *Group Financial Statement Consolidation* (dibahas pada [Konsolidasi Multi-Perusahaan](accounting-consolidation.md)).
3. Klik **Save** lalu muat ulang halaman agar seluruh menu terkait tampil di bawah **Accounting → More**.

![Pengaturan Akuntansi mengaktifkan fitur Controlling, Budgeting & AVC, Fixed Assets & CIP, dan Group Consolidation.](../../../assets/user-manual/accounting/accounting-settings.webp)

<a id="controlling-and-skf"></a>
## Cost & Profit Center Controlling dan Alokasi SKF

1. **Analytic Plans & Cost Centers**:
   * Atur dimensi analitik pada **Accounting → More → Configuration → Analytic Plans** (misalnya *Departments* dan *Projects*).
   * Buat unit organisasi pada **Configuration → Cost & Profit Centers** (lengkapi kode, **Category** seperti *Cost Center*, *Profit Center*, atau *Service / Shared*, hierarki induk, dan analytic plan).
   * Atur **Default Cost Center Rules** agar posting pada akun atau produk tertentu otomatis mengisi cost center bawaan.
2. **Statistical Key Figures (SKF) & Siklus Alokasi Biaya**:
   * Definisikan dasar alokasi (seperti jumlah karyawan, luas ruangan, atau unit server) di **Configuration → Statistical Key Figures**.
   * Buat aturan distribusi overhead di **Configuration → Cost Allocation Cycles** (cost center pengirim, penerima, pemicu SKF atau persentase tetap).
   * Jalankan alokasi berkala di **Accounting → More → Accounting → Cost Allocation Runs** lalu posting entri alokasinya.
3. **Pelaporan Analitik & Kinerja Pusat Biaya**:
   * Buka **Reporting → Analytic Report** atau **Reporting → Cost Center Performance** untuk membandingkan biaya aktual, pendapatan, dan alokasi overhead per pusat biaya.

![Cost & Profit Centers mengelompokkan departemen dan unit laba untuk akuntansi manajemen.](../../../assets/user-manual/accounting/cost-centers.webp)

![Analytic Report menggabungkan pendapatan dan beban terposting berdasarkan pusat biaya dan rencana analitik.](../../../assets/user-manual/accounting/analytic-report.webp)

<a id="budgets-and-avc"></a>
## Anggaran dan Kontrol Ketersediaan Real-Time (AVC)

Budget Availability Control memantau komitmen (Pesanan Pembelian) dan realisasi aktual (Tagihan Pemasok / Entri Jurnal) terhadap anggaran yang disetujui secara real-time:

1. **Budget Control Profiles**: Buka **Configuration → Budget Control Profiles** untuk menetapkan ambang peringatan dan blokir (misalnya *Strict Hard Stop: 80% Warn / 100% Block*).
2. **Membuat dan Mengaktifkan Anggaran**:
   * Buka **Accounting → More → Accounting → Budgets** lalu klik **New**.
   * Isi nama anggaran, rentang periode fiskal, dan **Budget Control Profile**.
   * Tambahkan baris anggaran berisi **Account**, **Cost Center**, dan **Planned Amount**.
   * Klik **Confirm** lalu **Approve & Activate AVC**. Saat aktif, form anggaran menampilkan saldo **Released**, **Committed**, **Actual**, dan **Available**.
3. **Memantau Komitmen, Amandemen, dan Utilisasi**:
   * Tinjau komitmen PO aktif di **Accounting → Budget Commitments**.
   * Ajukan realokasi atau penambahan anggaran tengah tahun melalui **Accounting → Budget Amendments** agar baseline awal dan anggaran revisi tetap terdokumentasi.
   * Pantau persentase serapan anggaran seluruh perusahaan di **Reporting → Budget Availability Control**.

![Anggaran AVC aktif melacak nominal Released, Committed, Actual, dan Available sesuai Budget Control Profile.](../../../assets/user-manual/accounting/budget-avc.webp)

<a id="fixed-assets-and-cip"></a>
## Aset Tetap, Penyelesaian CIP, dan Penyusutan

1. **Asset Classes**: Atur kelas aset di **Configuration → Asset Classes** lengkap dengan akun aset tetap, akumulasi penyusutan, beban penyusutan, metode, serta masa manfaat bawaan.
2. **Membuat Aset Tetap atau CIP**:
   * Buka **Accounting → More → Accounting → Assets & CIP** lalu klik **New**.
   * Isi nama aset, kode, **Asset Class** (otomatis mengisi akun Aset Tetap, Akumulasi Penyusutan, dan Beban Penyusutan bawaan beserta metode serta masa manfaat), **Asset Type** (*Fixed Asset* atau *Construction in Progress*), tanggal perolehan, dan nilai perolehan.
   * Tinjau atau sesuaikan isian **Fixed Asset / CIP Account**, **Accumulated Depreciation Account**, dan **Depreciation Expense Account** bila perlu.
3. **Menghitung Penyusutan & Menjalankan Aset**:
   * Klik **Compute Depreciation** untuk menyusun **Depreciation Board** per periode.
   * Konfirmasi aset sehingga statusnya berpindah ke **Running**.
   * Posting penyusutan berkala satu per satu lewat **Post Next Depreciation** pada form aset, atau secara massal di **Accounting → Depreciation Runs**.
4. **Kapitalisasi Aset Dalam Penyelesaian (CIP)**:
   * Kumpulkan biaya proyek modal pada aset CIP selama masa pembangunan.
   * Saat siap digunakan, buka **Accounting → CIP Settlements** untuk memindahkan akumulasi biaya CIP menjadi satu atau beberapa Aset Tetap yang siap disusutkan.

![Depreciation Board menjadwalkan setiap entri penyusutan bulanan sepanjang masa manfaat aset.](../../../assets/user-manual/accounting/asset-depreciation-board.webp)

<a id="troubleshooting"></a>
## Mengatasi Kendala Controlling, Anggaran, dan Aset

* **Menu Tidak Muncul di Bawah Accounting → More**: Pastikan sakelar fitur terkait aktif di **Accounting Settings** (cakupan Company maupun Global pada multi-perusahaan) lalu muat ulang halaman browser.
* **Utilisasi Anggaran & Peringatan Ambang**: Kolom **Util %** pada form Anggaran selaras langsung dengan **Reporting → Budget Availability Control** (`(Committed + Actual) / Released`), dan peringatan ambang batas (seperti melampaui 80%) juga tercatat pada chatter dokumen untuk jejak audit.
* **Penolakan Hard-Stop AVC**: Saat PO atau Tagihan Pemasok melebihi 100% sisa anggaran pada profil Hard Stop, kurangi nominal belanja, lakukan realokasi melalui **Budget Amendment**, atau minta tim Keuangan meninjau profil kontrol anggaran.

Untuk studi kasus langsung langkah demi langkah mengenai peringatan AVC 80%, blokir keras 100%, Amandemen Anggaran, posting & batch Depreciation Runs, serta CIP Settlement, lihat [Contoh Full Cycle Budget Control (AVC), Controlling & Depresiasi Aset Tetap](accounting-budget-depreciation-full-cycle-example.md).
