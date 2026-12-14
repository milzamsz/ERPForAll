---
schema: 1
id: user/hr-employees-and-org-chart
title: "Direktori Karyawan, Profil, Departemen, dan Struktur Organisasi"
description: "Menjelajahi Direktori Karyawan dalam tampilan Kanban dan List, mengelola profil karyawan dan departemen, menavigasi Struktur Organisasi interaktif, serta mengatur lokasi kerja dan jabatan."
audience: "functional"
kind: "task"
module: "hr"
version: "next"
lang: "id"
source_hash: "271e0a94b5d39221dfd1ee257cf314b637e2389d5c64bba865aaf6f50e19586d"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Direktori Karyawan, Profil, Departemen, dan Struktur Organisasi

Aplikasi **Employees** menyatukan direktori tenaga kerja, hierarki organisasi, departemen, jabatan, dan lokasi kerja perusahaan sambil melindungi data pribadi dan kontrak SDM melalui hak akses berbasis peran.

<a id="before-starting"></a>
## Prasyarat dan Peran SDM

* **Internal User**: Dapat membuka **Employees → Directory** dan **Departments** (kontak kerja publik, jabatan, departemen, atasan, dan struktur pelaporan) tanpa melihat data pribadi atau kontrak rahasia.
* **HR Officer (`HR User`)**: Membuka **Employees → Management** untuk membuat dan mengubah profil karyawan, mengelola riwayat kerja, keahlian, versi kontrak, serta laporan SDM.
* **HR Administrator**: Mengatur tipe karyawan, lokasi kerja, jadwal kerja, posisi jabatan, alasan pengunduran diri, tipe keahlian, dan bagian riwayat kerja.

<a id="employee-directory"></a>
## Menjelajahi Direktori Karyawan (Kanban dan List)

1. Buka aplikasi **Employees** dari pemilih aplikasi lalu pilih **Directory** (atau **Management** bagi petugas SDM).
2. Beralih antara tampilan **Kanban** (kartu visual lengkap dengan potret karyawan, jabatan, departemen, email kerja, dan tag) dan tampilan **List** (tabel untuk pengurutan serta penyaringan cepat).
3. Gunakan bilah pencarian untuk menyaring karyawan berdasarkan nama, departemen, jabatan, atasan, atau lokasi kerja.

![Direktori Karyawan tampilan Kanban menampilkan potret, jabatan, departemen, dan kontak kerja setiap anggota tim.](../../../assets/user-manual/hr/employee-directory-kanban.webp)

<a id="profiles-and-org-chart"></a>
## Mengelola Profil Karyawan dan Struktur Organisasi Interaktif

1. Klik kartu karyawan mana pun—atau klik **New** pada **Employees → Management**—untuk membuka form Profil Karyawan.
2. Lengkapi informasi kerja utama pada tab **Work**:
   * **Company**, **Department**, **Job Position / Job Title**, **Work Email**, **Work Phone**, dan **Work Location**.
   * **Manager** dan **Coach**: Memilih **Department** otomatis mengisi atasan departemen sebagai manajer bawaan karyawan dan langsung memperbarui struktur organisasi.
   * **Working Schedule** dan **Employee Type** (Penuh Waktu, Paruh Waktu, Kontraktor, Magang).
3. Gunakan **Struktur Organisasi Interaktif (Organization Chart)** di sisi kanan tab **Work** untuk melihat garis pelaporan (atasan → karyawan saat ini → bawahan langsung beserta jumlah tim) dan klik nama rekan mana pun untuk langsung membuka profilnya.
4. Gunakan tombol pintar di bagian atas (**History** dan **Team**) untuk meninjau riwayat kontrak atau daftar bawahan langsung seorang manajer.
5. Petugas SDM juga mengelola tab privat—**Payroll**, **Personal** (alamat rumah, kontak darurat, identitas), **End of Collaboration** (offboarding & alasan keluar), dan **Settings** (tautan akun pengguna ERP).

![Profil Karyawan menggabungkan detail Work, tombol pintar History dan Team, serta Struktur Organisasi Interaktif yang menampilkan atasan dan bawahan.](../../../assets/user-manual/hr/employee-org-chart.webp)

<a id="departments-and-configuration"></a>
## Mengatur Departemen, Jabatan, dan Lokasi Kerja

* **Departments** (**Employees → Departments**): Susun pohon departemen bertingkat (misalnya *Management → Engineering*, *Finance*, *Operations*) lengkap dengan manajer masing-masing unit.
* **Configuration** (**Employees → More → Configuration**):
  * **Employee**: Kelola *Employee Types*, *Work Locations* (Kantor Pusat, Cabang, Remote), *Departure Reasons*, dan *Tags*.
  * **Time Management**: Definisikan *Working Schedules* (jam kerja mingguan standar).
  * **Recruitment**: Kelola daftar baku *Job Positions*.

<a id="troubleshooting"></a>
## Mengatasi Kendala Data Karyawan

* **Tab Privat Tidak Tampil**: Hanya pengguna dalam grup **HR Officer** atau **HR Administrator** yang dapat membuka tab **Personal**, **Payroll**, dan **End of Collaboration**; karyawan biasa menggunakan **Directory** untuk informasi kerja publik.
* **Manager Tidak Terisi Otomatis**: Periksa apakah **Department** terpilih sudah memiliki **Manager** pada **Employees → Departments**, atau pilih **Manager** secara manual di tab **Work**.
