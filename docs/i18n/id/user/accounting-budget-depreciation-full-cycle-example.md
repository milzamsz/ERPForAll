---
schema: 1
id: user/accounting-budget-depreciation-full-cycle-example
title: "Contoh Full Cycle Budget Control (AVC), Controlling & Depresiasi Aset Tetap"
description: "Ikuti studi kasus nyata Kontrol Ketersediaan Anggaran (peringatan 80%, blokir keras 100%, dan Amandemen Anggaran), Depresiasi Aset Tetap satuan & massal, Penyelesaian CIP, dan Alokasi Biaya SKF."
audience: "functional"
kind: "tutorial"
module: "account"
version: "next"
lang: "id"
source_hash: "b598747e24f75c441d031789ebe4b3b1da086abdfef12d7aea7a9ec44176245b"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Contoh Full Cycle Budget Control (AVC), Controlling & Depresiasi Aset Tetap

Studi kasus ini memeragakan tiga siklus keuangan enterprise utama di aplikasi **Accounting** ERPForAll:
1. **Budget Control (AVC)**: Mulai dari mengaktifkan anggaran `$1,000.00` dengan profil Strict Hard-Stop (`80% Warn / 100% Block`), menyentuh realisasi `85%` (`Warning`), terkena **Blokir Keras (Hard-Stop Block)** saat melewati `100%`, menyetujui **Amandemen Anggaran** `+$500.00`, hingga berhasil memposting tagihan yang sebelumnya tertahan.
2. **Depresiasi Aset Tetap & CIP**: Memposting penyusutan garis lurus Periode 1 pada laptop `$1,200.00` (`$100/bln`), menjalankan **Depreciation Run** massal (`12` entri, `$5,865.29`), dan meninjau **CIP Settlement** sebesar `$42,500.00`.
3. **Controlling & Alokasi SKF**: Mendistribusikan overhead IT sebesar `$5,250.00` ke pusat biaya operasional serta mengaudit hasilnya di **Cost Center Performance**.

<a id="part-a-budget-avc"></a>
## Bagian A: Full Cycle Kontrol Ketersediaan Anggaran (AVC) Real-Time

<a id="avc-step-1-setup"></a>
### Langkah A1: Mengaktifkan Anggaran dengan Strict Hard-Stop AVC (`$1,000.00`)
1. Pastikan **Budgeting & AVC** dan **Controlling** aktif di **Accounting → More → Configuration → Settings**.
2. Buka **Accounting → More → Accounting → Budgets** lalu klik **New**:
   * **Name**: `FY AVC Cycle Budget`
   * **Budget Control Profile**: `Strict Hard Stop (80% Warn / 100% Block)`
   * **Baris Anggaran**: Akun `611000 Office Rent`, Cost Center `UM-QA-CC`, **Planned Amount**: **`$1,000.00`**
3. Klik **Confirm**, lalu **Approve & Activate AVC**. Anggaran kini menampilkan **Released = `$1,000.00`**, **Actual = `$0.00`**, **Available = `$1,000.00`**.

<a id="avc-step-2-warning"></a>
### Langkah A2: Realisasi 85% Memicu Status Peringatan (`BILL/2026/11/0023`)
1. Buka **Accounting → Vendors → Bills → New** untuk `Baja Sentosa Abadi`, isi **Bill Date**, tambahkan baris pada Akun `611000 Office Rent` dengan Cost Center `UM-QA-CC` senilai **`$850.00`**, klik **Save**, lalu **Confirm** (`BILL/2026/11/0023`).
2. Buka kembali form Anggaran:
   * **Actual** langsung diperbarui menjadi **`$850.00`**, **Available** turun menjadi **`$150.00`**, dan **AVC Status** berubah menjadi **`Warning`** (telah melewati ambang 80%).

![Anggaran AVC aktif setelah posting tagihan $850.00 BILL/2026/11/0023 menampilkan sisa Available $150.00 dan status AVC Warning.](../../../assets/user-manual/accounting/budget-85-warning.webp)

<a id="avc-step-3-hard-stop"></a>
### Langkah A3: Melampaui 100% dan Terkena Blokir Keras AVC (Hard-Stop)
1. Buat draf Tagihan Pemasok kedua sebesar **`$300.00`** pada Akun `611000 Office Rent` dan Cost Center `UM-QA-CC` yang sama (total belanja menjadi `$850 + $300 = $1,150.00`, melebihi batas keras `$1,000.00` sebesar `$150.00`).
2. Klik **Confirm**.
3. ERPForAll **langsung memblokir posting** dengan dialog galat AVC yang merinci angka persisnya:
   * `Released 1000.00, Committed 0, Actual 850.00, Requested 300.00, Hard Limit 1000.00 (shortfall 150.00)`.
   * Tagihan tetap aman di status **Draft**—tidak ada beban tak berizin yang masuk buku besar.

![Dialog blokir keras AVC menolak tagihan pemasok $300.00 karena kekurangan anggaran (shortfall) $150.00.](../../../assets/user-manual/accounting/budget-avc-hard-stop.webp)

<a id="avc-step-4-amendment-and-post"></a>
### Langkah A4: Menyetujui Amandemen Anggaran (`+$500.00`) dan Memposting Tagihan (`BILL/2026/11/0024`)
1. Buka **Accounting → More → Accounting → Budget Amendments** lalu klik **New**:
   * Pilih Anggaran target, **Process Type**: `Supplement (Increase Budget)`, pilih baris `611000 Office Rent` / `UM-QA-CC`, dan isi **Net Change**: **`+$500.00`**.
   * Klik **Confirm** lalu **Approve & Apply** (`Approved & Applied`).
2. Kembali ke draf Tagihan Pemasok `$300.00` lalu klik **Confirm** lagi. Kini tagihan berhasil diposting sebagai **`BILL/2026/11/0024`**!
3. Audit pembaruan anggaran dan laporannya:
   * **Form Anggaran**: Original `$1,000.00` + Revisions `$500.00` = **Released `$1,500.00`**, **Actual `$1,150.00`**, **Available `$350.00`**, **AVC Status = `Within Budget`**.
   * **Reporting → Budget Availability Control**: Menampilkan serapan **`76.67%`** (`$1,150 / $1,500`) bersama ringkasan anggaran seluruh perusahaan.

![Amandemen Anggaran berstatus Approved & Applied menambahkan +$500.00 ke baris anggaran Office Rent.](../../../assets/user-manual/accounting/budget-amendment-approved.webp)

![Anggaran AVC setelah suplemen +$500.00 dan posting tagihan $300.00 menampilkan Released $1,500.00, Actual $1,150.00, Available $350.00, dan Within Budget.](../../../assets/user-manual/accounting/budget-after-amendment.webp)

![Laporan Budget Availability Control (AVC) merangkum Original, Revisions, Released, Committed, Actual, Available, dan Util % lintas seluruh anggaran aktif.](../../../assets/user-manual/accounting/budget-avc-report.webp)

<a id="part-b-depreciation-and-cip"></a>
## Bagian B: Full Cycle Depresiasi Aset Tetap, Batch Run & Penyelesaian CIP

<a id="depr-step-1-single-asset"></a>
### Langkah B1: Mendaftarkan Aset dan Memposting Depresiasi Periode 1 (`GEN/2026/11/0005`)
1. Buka **Accounting → More → Accounting → Assets & CIP → New**:
   * Isi **Name**: `Laptop Asset`, **Acquisition Value**: **`$1,200.00`**, **Method**: `Straight Line`, **Duration**: `12` bulan (`$100.00/bln`), serta lengkapi **Fixed Asset Account** (`151000`), **Accumulated Depreciation** (`151900`), **Depreciation Expense** (`681000`), dan Cost Center `UM-QA-CC`.
2. Klik **Compute Depreciation** (menghasilkan 12 jadwal bulanan masing-masing `$100.00`) lalu konfirmasi menjadi **Running**.
3. Klik **Post Next Depreciation** untuk memposting Periode 1:
   * Baris Periode 1 berubah menjadi **`Posted`** dan tertaut ke Entri Jurnal **`GEN/2026/11/0005`** (Dr `681000 Depreciation of Equipment` `$100.00` [Cost Center `UM-QA-CC`] / Cr `151900 Accumulated Depreciation` `$100.00`).
   * Ringkasan aset otomatis terbarui menjadi **Cumulative Depreciation = `$100.00`** dan **Net Book Value = `$1,100.00`**.

![Form Aset Tetap setelah posting depresiasi Periode 1 menampilkan Nilai Buku $1,100.00, Akumulasi Penyusutan $100.00, dan tautan jurnal GEN/2026/11/0005.](../../../assets/user-manual/accounting/asset-posted-depreciation.webp)

<a id="depr-step-2-batch-run"></a>
### Langkah B2: Menjalankan Batch Depreciation Run Akhir Bulan
Alih-alih membuka setiap aset satu per satu saat tutup buku bulanan:

1. Buka **Accounting → More → Accounting → Depreciation Runs** lalu klik **New**.
2. Isi nama run (misalnya `Nov 2026 Depreciation Run`) dan **Cutoff Date** (`11/26/2026`).
3. Jalankan dan posting run tersebut. ERPForAll mengumpulkan seluruh baris penyusutan jatuh tempo dari semua aset aktif dalam satu proses—memposting **`12` entri senilai total `$5,865.29`** dan mengubah status menjadi **`Posted`**.

![Batch Depreciation Run berstatus Posted merangkum 12 entri penyusutan jatuh tempo senilai total $5,865.29 hingga tanggal batas.](../../../assets/user-manual/accounting/depreciation-run-posted.webp)

<a id="depr-step-3-cip-settlement"></a>
### Langkah B3: Mengapitalisasi Aset Dalam Penyelesaian (CIP Settlement)
Ketika proyek modal (aset CIP) selesai dibangun dan siap beroperasi:

1. Buka **Accounting → More → Accounting → CIP Settlements** (meninjau `Conveyor section commissioned` sebagai contoh nyata).
2. Pilih **CIP Asset** sumber (`Automated Packaging Line Expansion (CIP)`), **Settlement Date**, dan **Mode** (*Partial Settlement* atau *Full Settlement*).
3. Tentukan Aset Tetap penerima (`Conveyor section into service`, Akun `151000 Office Equipment`, Cost Center `Manufacturing Plant A`) beserta nominal kapitalisasi (**`$42,500.00`**).
4. Posting settlement: ERPForAll membentuk Entri Jurnal **`GEN/2026/11/0002`** memindahkan `$42,500.00` dari CIP ke Aset Tetap yang dapat disusutkan dan menandai status **`Settled`**.

![Catatan CIP Settlement berstatus Settled mengapitalisasi $42,500.00 lewat jurnal GEN/2026/11/0002 menjadi Aset Tetap siap pakai.](../../../assets/user-manual/accounting/cip-settlement-settled.webp)

<a id="part-c-audit-table"></a>
## Bagian C: Ringkasan Dampak Keuangan, Anggaran & Controlling

| Siklus & Kejadian | Referensi Dokumen | Dampak Buku Besar / Anggaran / Aset |
| --- | --- | --- |
| **Aktivasi Anggaran** | `AVC Cycle Budget` | Released `$1,000.00` (`Strict Hard Stop 80%/100%`) |
| **Realisasi 85%** | `BILL/2026/11/0023` | Dr `611000` `$850` / Cr Utang `$850` → Sisa `$150` (`Warning`) |
| **Percobaan >100%** | Draf Tagihan (`$300`) | **Diblokir** AVC Hard Stop (`shortfall $150.00`, nol posting GL) |
| **Suplemen Anggaran** | Amandemen `+$500` | Released `$1,000 → $1,500` (`Approved & Applied`) |
| **Tagihan ke-2 Diposting** | `BILL/2026/11/0024` | Dr `611000` `$300` / Cr Utang `$300` → Actual `$1,150` / Available `$350` (`76.67%`) |
| **Depresiasi Periode 1** | `GEN/2026/11/0005` | Dr `681000` `$100` / Cr `151900` `$100` → Nilai Buku Laptop `$1,200 → $1,100` |
| **Batch Depreciation Run** | `Nov 2026 Run` | `12` entri jatuh tempo diposting (total penyusutan `$5,865.29`) |
| **CIP Settlement** | `GEN/2026/11/0002` | Dr `151000 Aset Tetap` `$42,500` / Cr `Akun CIP` `$42,500` (`Settled`) |
| **Alokasi Biaya SKF** | `IT Overhead Nov 2026` | `$5,250.00` dialokasikan dari `IT Shared Services` → `Manufacturing Plant A` (`$3,150`) & `Commercial Sales` (`$2,100`) |

Verifikasi hasil gabungan Controlling + Anggaran di **Accounting → More → Reporting → Cost Center Performance** (di mana `UM-QA-CC` menampilkan `$1,150.00` Sewa Kantor + `$100.00` Depresiasi = **`$1,250.00` Total Actual**) serta pada **Trial Balance** (`611000 Office Rent: $1,150.00`, `681000 Depreciation of Equipment: $12,678.63`).
