---
schema: 1
id: user/hr-contracts-skills-and-analytics
title: "Kontrak Kerja, Keahlian, Riwayat Kerja, dan Analitik SDM"
description: "Melacak riwayat kontrak kerja berversi, mencatat riwayat kerja, keahlian, dan sertifikasi karyawan, serta menganalisis tenaga kerja lewat Headcount Analysis, Contract History, dan Skills Inventory."
audience: "functional"
kind: "task"
module: "hr"
version: "next"
lang: "id"
source_hash: "03faf963816eb80174ae3959e0cfe9a1f22d19d50e0d98f29603e674b2ca9489"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Kontrak Kerja, Keahlian, Riwayat Kerja, dan Analitik SDM

Tim SDM menggunakan **Resume & Skills**, **Contract History**, dan **HR Reporting** di aplikasi **Employees** untuk melacak kualifikasi karyawan, menjaga versi kontrak kerja dari waktu ke waktu, serta memantau jumlah karyawan dan status kontrak di seluruh perusahaan.

<a id="resume-and-skills"></a>
## Melacak Riwayat Kerja (Resume), Keahlian, dan Sertifikasi

1. Buka profil karyawan pada **Employees → Management** lalu pindah ke tab **Resume**:
   * **Resume**: Catat tonggak karier kronologis berdasarkan **Resume Sections** (diatur di **Employees → More → Configuration → Resume Sections**, seperti *Experience*, *Education*, atau *Internal Milestones*) lengkap dengan tanggal mulai/selesai dan deskripsi.
   * **Skills & Certifications**: Tambahkan keahlian terstruktur berdasarkan **Skill Types** (**Configuration → Skill Types**, seperti *Languages*, *Technical*, atau *Certifications*) beserta tingkat kemahiran dan masa berlakunya.
2. Untuk meninjau atau memperbarui entri lintas organisasi sekaligus, buka **Employees → More → Learning → Resume Entries** dan **Employees → More → Learning → Skills & Certifications**.

![Tab Resume menampilkan linimasa riwayat karier berdampingan dengan bilah kemahiran Skills & Certifications.](../../../assets/user-manual/hr/employee-resume-skills.webp)

![Skills & Certifications menyediakan daftar terpusat kompetensi dan tingkat sertifikasi karyawan seluruh perusahaan.](../../../assets/user-manual/hr/skills-certifications.webp)

<a id="contracts-and-versions"></a>
## Mengelola Kontrak Kerja dan Riwayat Versi

ERPForAll menyimpan ketentuan kerja dalam catatan versi bertanggal sehingga promosi, mutasi departemen, penyesuaian gaji, dan perpanjangan kontrak tetap dapat diaudit sepenuhnya:

1. Dari profil karyawan mana pun, klik tombol pintar **History** (misalnya `2 History`) untuk meninjau setiap versi kontrak/penugasan bertanggal bagi karyawan tersebut.
2. Buka **Employees → More → Reporting → Contract History** untuk memeriksa kontrak seluruh karyawan—termasuk nama karyawan, departemen, jabatan, tanggal efektif mulai/akhir, jadwal kerja, dan status kontrak.
3. Saat karyawan mendapat promosi atau perpanjangan kontrak, buat versi bertanggal baru daripada menimpa riwayat lama agar catatan periode sebelumnya tetap akurat untuk audit SDM dan penggajian.

**Contract History** menentukan ketentuan kerja. Tab **Payroll** karyawan menampilkan **Current Contract** yang berlaku hari ini. Jika tidak ada, tab menampilkan kontrak berikutnya atau kontrak terakhir. Ubah upah atau tanggal pada kontrak tersebut atau buat kontrak baru sejak tanggal perubahan. Penggajian hanya membayar berdasarkan kontrak ini. Jika karyawan belum memiliki kontrak, Anda bisa mencatat tanggal dan upah di tab itu, misalnya untuk kesepakatan sebelum mulai bekerja. Data tersebut belum menjadi dasar pembayaran.

![Contract History menyajikan daftar terpusat kontrak kerja berversi lengkap dengan tanggal efektif, departemen, dan statusnya.](../../../assets/user-manual/hr/contract-history.webp)

<a id="hr-analytics"></a>
## Menganalisis Data Tenaga Kerja (Headcount & Skills Inventory)

Buka **Employees → More → Reporting** untuk memantau KPI tenaga kerja:

* **Headcount Analysis**: Laporan interaktif yang merinci jumlah karyawan aktif per departemen, jabatan, lokasi kerja, manajer, dan tipe karyawan—otomatis terbarui saat staf baru bergabung atau keluar.
* **Contract History**: Memantau kontrak aktif, mendatang, dan mendekati habis masa berlaku agar perpanjangan tidak terlewat.
* **Skills Inventory**: Membantu manajer dan SDM menemukan karyawan bersertifikasi atau berkeahlian khusus lintas departemen untuk penugasan proyek maupun audit kepatuhan.

![Headcount Analysis melacak jumlah karyawan aktif per departemen, manajer, dan unit organisasi secara real-time.](../../../assets/user-manual/hr/headcount-analysis.webp)

<a id="troubleshooting"></a>
## Mengatasi Kendala Data & Laporan SDM

* **Tipe Keahlian atau Bagian Resume Belum Tersedia**: Sebelum mencatat keahlian atau riwayat kerja pada database baru, minta HR Administrator mendefinisikan data awal di **Employees → More → Configuration → Skill Types** dan **Resume Sections**.
* **Karyawan Baru Belum Muncul di Headcount**: Pastikan profil karyawan tersimpan pada perusahaan aktif yang dipilih di pojok kanan atas dan tidak berstatus diarsipkan.
