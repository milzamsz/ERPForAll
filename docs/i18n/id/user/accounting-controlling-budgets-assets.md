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
source_hash: "9477ced7f86c727580336bd87d4f78e607748a6ccadeabf97ee875218486e21e"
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
   * **Controlling** — *Cost Center & Profit Center Controlling* (membuka Analytic Dimensions, Cost & Profit Centers, Analytic Assignment Rules, Statistical Key Figures, Cost Allocation Cycles/Runs, dan Cost Center Performance).
   * **Budgeting & AVC** — *Advanced Budgeting & Availability Control (AVC)* (membuka Budget Control Profiles, Budgets, Budget Amendments, Budget Commitments, dan laporan Budget Availability Control).
   * **Fixed Assets & CIP** — *Fixed Assets & Construction in Progress (CIP)* (membuka Asset Classes, Assets & CIP, CIP Settlements, dan Depreciation Runs).
   * **Group Consolidation** — *Group Financial Statement Consolidation* (dibahas pada [Konsolidasi Multi-Perusahaan](accounting-consolidation.md)).
3. Klik **Save** lalu muat ulang halaman agar seluruh menu terkait tampil di bawah **Accounting → More**.

![Pengaturan Akuntansi mengaktifkan fitur Controlling, Budgeting & AVC, Fixed Assets & CIP, dan Group Consolidation.](../../../assets/user-manual/accounting/accounting-settings.webp)

<a id="controlling-and-skf"></a>
## Cost & Profit Center Controlling dan Alokasi SKF

1. **Analytic Dimensions & Cost Centers**
   * Atur dimensi analitik pada **Accounting → More → Configuration → Analytic Dimensions** (misalnya *Departments* dan *Projects*).
   * Buat unit organisasi pada **Configuration → Cost & Profit Centers** (lengkapi kode, **Category** seperti *Cost Center*, *Profit Center*, atau *Service / Shared*, hierarki induk, dan analytic plan).
   * Atur **Analytic Assignment Rules** di tiap perusahaan atau cabang. Aturan mitra tanpa produk atau awalan akun berlaku untuk akun pendapatan dan beban. Gunakan awalan akun untuk memasukkan akun neraca. Setelah peningkatan versi, periksa kemungkinan salah penetapan pada baris analitik piutang, utang, bank dan pajak. Nilai posting terdahulu tetap tersimpan.
   * Hanya aturan pertama yang cocok yang berlaku. Untuk membagi seluruh nominal ke beberapa pusat biaya, gunakan **Analytic Distribution** pada aturan tersebut. Tinjau aturan lama dengan **Allocation %** di bawah 100. Versi sebelumnya mengabaikan persentase itu dan membebankan seluruh nominal. Untuk aturan baru dan perubahan persentase, nilainya harus 100.
2. **Statistical Key Figures (SKF) & Siklus Alokasi Biaya**:
   * Definisikan dasar alokasi (seperti jumlah karyawan, luas ruangan, atau unit server) di **Configuration → Statistical Key Figures**.
   * Buat aturan distribusi overhead di **Configuration → Cost Allocation Cycles** (cost center pengirim, penerima, pemicu SKF atau persentase tetap). Untuk setiap aturan, persentase tetap semua penerima harus berjumlah 100%. Jika ingin memindahkan sebagian saldo, isi **Sender Share %**. Semua aturan dengan pengirim yang sama membagi saldo awal pengirim tersebut pada langkah pertamanya, termasuk nilai kredit. Jumlah porsinya tidak boleh melebihi 100%.
   * Alokasi mempertahankan dimensi lain pada setiap baris asal, termasuk setelah proyek selesai atau dimensi baru menjadi wajib. Pengirim dan penerima harus tetap tersedia dan menerima posting sekunder pada tanggal posting.
   * Jalankan alokasi berkala di **Accounting → More → Accounting → Cost Allocation Runs** lalu posting entri alokasinya. **Posting Date** secara bawaan mengikuti **Period End**. Pilih tanggal di dalam periode agar biaya bulan berikutnya tidak berubah. Eksekusi dan pembalikan menggunakan tanggal posting tersebut. Sistem menolak keduanya jika tanggal terkunci atau periode akuntansi sudah ditutup.
3. **Pelaporan Analitik & Kinerja Pusat Biaya**:
   * Buka **Reporting → Primary Assignment Report** atau **Reporting → Cost Center Performance** untuk membandingkan biaya aktual, pendapatan, dan alokasi overhead per pusat biaya.

![Cost & Profit Centers mengelompokkan departemen dan unit laba untuk akuntansi manajemen.](../../../assets/user-manual/accounting/cost-centers.webp)

![Primary Assignment Report menggabungkan pendapatan dan beban terposting berdasarkan pusat biaya dan rencana analitik.](../../../assets/user-manual/accounting/analytic-report.webp)

<a id="budgets-and-avc"></a>
## Anggaran dan Kontrol Ketersediaan Real-Time (AVC)

Budget Availability Control memantau komitmen (Pesanan Pembelian) dan realisasi aktual (Tagihan Pemasok / Entri Jurnal) terhadap anggaran yang disetujui secara real-time:

1. **Budget Control Profiles**: Buka **Configuration → Budget Control Profiles** untuk menetapkan ambang peringatan dan blokir (misalnya *Strict Hard Stop: 80% Warn / 100% Block*).
2. **Membuat dan Mengaktifkan Anggaran**:
   * Buka **Accounting → More → Accounting → Budgets** lalu klik **New**.
   * Isi nama anggaran, rentang periode fiskal, dan **Budget Control Profile**.
   * Tambahkan baris dengan **Account**, **Cost Center**, dan **Current Budget**. Tanggal awal dan akhir mengikuti anggaran. Periode baris dapat diperpendek dalam rentang itu. Perubahan **Current Budget** memperbarui **Original Budget** setelah dikurangi revisi. **Release %** menentukan jumlah yang dapat digunakan.
   * Klik **Confirm** lalu **Approve & Activate AVC**. Saat aktif, form anggaran menampilkan saldo **Released**, **Committed**, **Actual**, dan **Available**.
   * Persetujuan menghitung pesanan terkonfirmasi, permintaan disetujui dan tagihan terposting yang sudah ada dalam periode tersebut. Jika nilainya melampaui batas, anggaran tetap disetujui dan baris menampilkan **Exceeded**. Klik **Refresh Availability** untuk menghitung ulang.
   * Baris dengan **Cost Center** saja menghitung beban pada anggaran operasional, serta beban dan aset pada anggaran modal.
3. **Memantau Komitmen, Amandemen, dan Utilisasi**:
   * Tinjau komitmen PO aktif di **Accounting → Budget Commitments**.
   * Ajukan realokasi atau penambahan anggaran tengah tahun melalui **Accounting → Budget Amendments** agar baseline awal dan anggaran revisi tetap terdokumentasi.
   * **Reporting → Budget Availability Control** memisahkan total anggaran belanja dan target pendapatan. Anggaran yang menunggu persetujuan muncul dalam daftar dan belum masuk kedua total.
4. **Menutup tahun anggaran**
   * Lepaskan reservasi dan komitmen pembelian yang masih terbuka atau pindahkan melalui **Budget Amendments → Year-End Carryforward**. Pilih anggaran periode berikutnya dengan jenis dan perusahaan yang sama. Baris yang cakupannya sama dan mencakup seluruh periode tujuan menerima dana sebagai revisi. Jika belum ada baris yang sesuai, amandemen membuatnya.
   * Hanya Accounting Manager yang dapat menutup, membatalkan atau mengembalikan anggaran yang sudah disetujui ke draf. Klik **Reopen** untuk membuka kembali anggaran tertutup, misalnya untuk menyelesaikan komitmen yang masih terbuka sebelum pembaruan sistem.

![Anggaran AVC aktif melacak nominal Released, Committed, Actual, dan Available sesuai Budget Control Profile.](../../../assets/user-manual/accounting/budget-avc.webp)

<a id="fixed-assets-and-cip"></a>
## Aset Tetap, Penyelesaian CIP, dan Penyusutan

1. **Asset Classes**: Atur kelas aset di **Configuration → Asset Classes** lengkap dengan akun aset tetap, akumulasi penyusutan, beban penyusutan, metode, serta masa manfaat bawaan.
2. **Membuat Aset Tetap atau CIP**:
   * Buka **Accounting → More → Accounting → Assets & CIP** lalu klik **New**.
   * Isi nama aset, kode, **Asset Class** (otomatis mengisi akun Aset Tetap, Akumulasi Penyusutan, dan Beban Penyusutan bawaan beserta metode serta masa manfaat), **Asset Type** (*Fixed Asset* atau *Construction in Progress*), tanggal perolehan, dan nilai perolehan.
   * Tinjau atau sesuaikan isian **Fixed Asset / CIP Account**, **Accumulated Depreciation Account**, dan **Depreciation Expense Account** bila perlu.
   * Untuk tanah dan aset lain yang tidak disusutkan, pilih **No Depreciation** pada aset atau kelas, biarkan nilai sisa nol lalu klik **Confirm**. Aset ini tidak memerlukan akun atau jadwal penyusutan.
   * Untuk aset yang sudah digunakan, masukkan biaya perolehan awal, tanggal perolehan dan masa manfaat penuh. Isi **Opening Accumulated Depreciation** dengan jumlah yang sudah dibukukan dan tentukan **First Remaining Depreciation Date**. Jadwal melewati angsuran sebelumnya dan membagi sisa nilai yang dapat disusutkan ke angsuran berikutnya. Contohnya, setelah 24 angsuran bulanan sebesar 5 untuk aset seharga 480 dengan masa manfaat 96 bulan, masukkan 120. Sisa 72 angsuran masing-masing sebesar 5. Jurnal saldo awal harus sudah memuat 120 tersebut. Konfirmasi aset tidak membukukannya lagi.
3. **Menghitung Penyusutan & Menjalankan Aset**:
   * Klik **Compute Depreciation** untuk menyusun **Depreciation Board** per periode.
   * Dengan **Pro-Rata Temporis**, penyusutan pertama mencakup tanggal akuisisi hingga akhir periodenya berdasarkan 30 hari per bulan. Tambahan satu angsuran di akhir mencakup sisanya. Periode beberapa bulan mengikuti tahun fiskal. Untuk penyusutan tahunan dengan tahun kalender, pembelian pada 16 Oktober menghasilkan penyusutan pertama sebesar 2,5 dari 12 bulan.
   * Klik **Confirm** untuk mengubah status menjadi **Running** dan menyusun ulang jadwal dari nilai di formulir. Setelah itu kelas, nilai, tanggal, metode, jurnal dan akun terkunci. Nama, penetapan analitik dan **Disposal Gain/Loss Account** masih dapat diubah.
   * Gunakan **Post Next Depreciation** pada aset untuk satu angsuran atau buka **Accounting → Depreciation Runs** untuk semua aset berjalan. Setiap langkah memposting hingga 500 entri. Jika masih ada angsuran jatuh tempo, status tetap draf. Klik **Post Remaining Depreciations** sampai status menjadi **Posted**.
4. **Kapitalisasi Aset Dalam Penyelesaian (CIP)**:
   * Selama pembangunan, pilih proyek pada **Asset / CIP** di baris pesanan pembelian, tagihan dan jurnal agar baris memakai akun proyek. Pajak tagihan yang tidak dapat dikembalikan dan tidak memiliki akun pajak sendiri juga menjadi biaya proyek.
   * Saat aset siap digunakan, buka **Accounting → CIP Settlements** untuk mengalihkan biaya CIP ke satu atau beberapa aset tetap. Penyelesaian mencakup biaya hingga **Settlement Date**. Biaya berikutnya tetap di CIP hingga penyelesaian selanjutnya.
   * Gunakan **Share %** dengan total 100 atau isi **Fixed Amount** jika persentase semua aturan nol. Sistem menolak campuran kedua metode.
   * Tagihan atau kredit yang diposting setelah penyelesaian membuka kembali proyek. Ubah aturan ke **Existing Fixed Asset (Post-Capitalization)** dengan aset penerima biaya awal, lalu lakukan penyelesaian lagi. Kredit menurunkan nilai aset dan harus memakai **Full Final Settlement**.
   * **Reverse Settlement** membatalkan penyelesaian. Jika penyelesaian berikutnya menambahkan biaya pada aset yang dibuat sebelumnya, batalkan penyelesaian berikutnya lebih dahulu.
   * Pada **Asset & CIP History Sheet**, gunakan tanggal tutup buku untuk memeriksa penyelesaian, pembalikan, penyusutan dan pelepasan yang sudah terjadi hingga tanggal tersebut.
5. **Menjual, melepas atau menutup aset**
   * Posting penyusutan yang jatuh tempo sampai hari pelepasan.
   * Pada aset berjalan atau tertutup, isi **Disposal Date** (kosongkan untuk hari ini) dan **Disposal Gain/Loss Account** lalu klik **Dispose / Scrap**. Jurnal menghapus biaya perolehan dan akumulasi penyusutan serta membukukan sisa nilai buku ke akun tersebut.
   * **Close Asset** menghentikan penyusutan. Nilai buku tetap tercatat sampai Anda mengklik **Dispose / Scrap**. Klik **Reopen Asset** untuk melanjutkan penyusutan.
6. **Mengoreksi kesalahan**. Lakukan pembalikan dari aset agar nilainya tetap sama dengan buku besar. **Reverse Entry** pada jurnal tidak berlaku untuk langkah ini.
   * **Undo Last Depreciation** membalik jurnal penyusutan terakhir dan menjadwalkannya kembali. Ulangi untuk angsuran sebelumnya.
   * **Undo Disposal** membalik jurnal pelepasan dan mencatat aset kembali dalam pembukuan.
   * Pembalikan memakai tanggal jurnal asal. Jika bulan tersebut terkunci, sistem memindahkannya ke bulan terbuka pertama.

![Depreciation Board menjadwalkan setiap entri penyusutan bulanan sepanjang masa manfaat aset.](../../../assets/user-manual/accounting/asset-depreciation-board.webp)

<a id="troubleshooting"></a>
## Mengatasi Kendala Controlling, Anggaran, dan Aset

* **Menu Tidak Muncul di Bawah Accounting → More**: Pastikan sakelar fitur terkait aktif di **Accounting Settings** (cakupan Company maupun Global pada multi-perusahaan) lalu muat ulang halaman browser.
* **Utilisasi Anggaran & Peringatan Ambang**: Kolom **Util %** pada form Anggaran selaras langsung dengan **Reporting → Budget Availability Control** (`(Committed + Actual) / Released`), dan peringatan ambang batas (seperti melampaui 80%) juga tercatat pada chatter dokumen untuk jejak audit.
* **Penolakan Hard-Stop AVC**: Saat PO atau Tagihan Pemasok melebihi 100% sisa anggaran pada profil Hard Stop, kurangi nominal belanja, lakukan realokasi melalui **Budget Amendment**, atau minta tim Keuangan meninjau profil kontrol anggaran.

Untuk studi kasus langsung langkah demi langkah mengenai peringatan AVC 80%, blokir keras 100%, Amandemen Anggaran, posting & batch Depreciation Runs, serta CIP Settlement, lihat [Contoh Full Cycle Budget Control (AVC), Controlling & Depresiasi Aset Tetap](accounting-budget-depreciation-full-cycle-example.md).
