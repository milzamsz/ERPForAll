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
source_hash: "6e989ee7a9a8b5a2848493a6e1e0ffbf2b48f1c90fb3ba19cc33ae749e07dea1"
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

<a id="registering-a-departure"></a>
## Mencatat Karyawan Keluar

1. Buka karyawan di **Employees → Management**, lalu klik **End of Collaboration**.
2. Pilih **Departure Reason** dan **Departure Date**. **Set Contract End Date** dan **Archive Employee** aktif secara bawaan. **Set Contract End Date** mengakhiri kontrak yang berjalan di **Contract History** pada tanggal keluar dan membatalkan kontrak yang dimulai setelahnya. Dengan begitu, gaji dibayarkan sampai hari kerja terakhir. Jika opsi ini dimatikan, kontrak tetap seperti semula.
3. Jika karyawan memiliki akun pengguna tertaut yang masih aktif, dialog juga mencakup akun tersebut:
   * Administrator melihat **Archive linked user**, yang aktif secara bawaan. Pengarsipan mengakhiri sesi pengguna, dan pengguna tidak dapat masuk lagi. Opsi ini tidak bergantung pada **Archive Employee**. Nonaktifkan untuk mempertahankan akun. Tautan tanda tangan untuk permintaan yang dikirim pengguna ini juga berhenti berfungsi. Alihkan permintaan ke rekan kerja melalui **Change Sender** ([Documents and Sign](https://github.com/IndoERP/ERPForAll/blob/main/docs/documents-and-sign.md)). Jika pengguna yang sama memiliki data karyawan aktif di perusahaan lain, dialog memberi tahu dan opsi ini nonaktif.
   * Pengguna lain melihat catatan bahwa akun tertaut tetap aktif. Minta administrator mengarsipkannya di **Settings → Users & Companies → Users**. Tidak seorang pun dapat mengarsipkan akunnya sendiri.
4. Klik **Confirm Departure**. Pesan yang muncul menyebutkan status pengarsipan karyawan dan akun tertaut serta kontrak yang berubah. Untuk memperbaiki tanggal, klik **Restore Collaboration** lalu catat ulang tanggal keluar. Jika Timesheets terpasang, pesan itu juga mencantumkan minggu yang masih menunggu persetujuan peninjau ([Timesheets](https://github.com/IndoERP/ERPForAll/blob/main/docs/timesheets.md)). Jika masih ada karyawan aktif yang mencantumkan orang ini sebagai **Manager**, pesan tersebut menyebutkan jumlahnya. Pilih atasan baru untuk mereka. Sementara itu, permintaan cuti yang menunggu persetujuan atasan lama dialihkan ke SDM.

**Restore Collaboration** mengaktifkan kembali karyawan yang diarsipkan, menghapus catatan keluar, dan membuka kembali kontrak yang diakhiri saat karyawan keluar. Jika karyawan tidak memiliki kontrak di **Contract History**, tindakan ini mengosongkan **Contract End Date** yang diisi saat pencatatan keluar. Masukkan kembali tanggal akhir yang disepakati, jika ada. Tindakan ini juga tersedia sebelum tanggal keluar, misalnya ketika karyawan menarik pengunduran diri. Mengosongkan **Departure Date** memberi hasil yang sama. Administrator mengaktifkan kembali akun pengguna secara terpisah.

<a id="departments-and-configuration"></a>
## Mengatur Departemen, Jabatan, dan Lokasi Kerja

* **Departments** (**Employees → Departments**): Susun pohon departemen bertingkat (misalnya *Management → Engineering*, *Finance*, *Operations*) lengkap dengan manajer masing-masing unit.
* **Configuration** (**Employees → More → Configuration**):
  * **Employee**: Kelola *Employee Types*, *Work Locations* (Kantor Pusat, Cabang, Remote), *Departure Reasons*, dan *Tags*.
  * **Time Management**: Definisikan *Working Schedules* (jam kerja mingguan standar).
  * **Recruitment**: Kelola daftar baku *Job Positions*.

<a id="troubleshooting"></a>
## Mengatasi Kendala Data Karyawan

* Hanya anggota **HR Officer** atau **HR Administrator** yang dapat membuka tab **Personal**, **Payroll**, dan **End of Collaboration**. Karyawan lain dapat melihat informasi kerja publik di **Directory**. Riwayat, catatan, aktivitas, dan berkas karyawan juga hanya terlihat oleh SDM. Rekan yang disebut dalam pesan atau diberi tugas tetap menerima pesan atau tugas tersebut.
* **Manager Tidak Terisi Otomatis**: Periksa apakah **Department** terpilih sudah memiliki **Manager** pada **Employees → Departments**, atau pilih **Manager** secara manual di tab **Work**.
