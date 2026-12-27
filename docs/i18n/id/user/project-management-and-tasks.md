---
schema: 1
id: user/project-management-and-tasks
title: "Manajemen Proyek: Ringkasan, Proyek, Papan Tugas, Tahap, dan Subtugas"
description: "Memantau pekerjaan terbuka dan terlambat dari Project Overview, menata proyek dengan tahap alur kerja masing-masing, mengelola tugas pada tampilan Kanban, List, Form, dan Calendar, serta melacak subtugas, tag, dan riwayat percakapan."
audience: "functional"
kind: "task"
module: "project"
version: "next"
lang: "id"
source_hash: "23a14fb72abe51ab09f589c065366542df23ed9fb0c80fbd9b02510db47f9397"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Manajemen Proyek: Ringkasan, Proyek, Papan Tugas, Tahap, dan Subtugas

Aplikasi **Project** (`project`) mengelola proyek pelanggan maupun inisiatif internal secara terstruktur melalui daftar proyek, tahap alur kerja per proyek, tugas, dan subtugas, lengkap dengan riwayat percakapan serta pemisahan visibilitas antarperusahaan.

<a id="before-starting"></a>
## Prasyarat dan Peran Proyek

* **Project / User (`project.group_project_user`)**: Membuka **Project → Overview**, **Projects**, **Tasks**, dan **My Tasks**; membuat serta memperbarui tugas dan subtugas; memindahkan tugas antartahap; mengubah status dan prioritas tugas; serta membuat tag baru.
* **Project / Manager (`project.group_project_manager`)**: Memiliki seluruh hak pengguna ditambah wewenang membuat dan menghapus proyek, menghapus tugas, serta mengatur **Stages** dan **Tags** melalui **Project → Configuration**. Administrator pengaturan sistem otomatis mewarisi peran **Project / Manager**.

<a id="project-overview"></a>
## Memantau Pekerjaan dari Project Overview

Mengklik **Project** di peluncur aplikasi langsung membuka **Project Overview** (`Project → Overview`) sebagai dasbor ringkasan operasional seluruh pekerjaan aktif:

1. Tinjau kartu indikator utama di bagian atas: **Open tasks**, **My open tasks**, **Overdue**, **Changes requested**, **Open and unassigned**, dan **Important and open**, berdampingan dengan pemilih rentang waktu.
2. Klik kartu indikator mana saja untuk menyaring tabel tugas secara instan; klik kembali kartu yang sama untuk menghapus saringan.
3. Buka kelompok proyek mana pun (misalnya *Website Redesign* atau *Warehouse Move*) untuk memeriksa kolom **Priority**, **Title**, **Project**, **Assignees**, **Customer**, **Deadline**, **Tags**, **Stage**, dan **Status**, atau klik **+ New** untuk langsung membuat tugas baru.

Tugas proyek yang diarsipkan tidak muncul di ikhtisar, **Tasks**, **My Tasks** atau **Planning**. Anda tetap dapat membukanya lewat tombol **Tasks** pada proyek tersebut.

![Project Overview menyatukan kartu indikator tugas terbuka, terlambat, belum ditugaskan, dan prioritas tinggi dengan tabel tugas yang dikelompokkan per proyek.](../../../assets/user-manual/project/project-overview.webp)

<a id="projects-and-stages"></a>
## Membuat Proyek dan Mengatur Tahap Per Proyek

1. Buka **Project → Projects** untuk melihat daftar proyek aktif dalam tampilan **Kanban** atau **List**, yang masing-masing menampilkan pelanggan, tanggal mulai dan selesai, tag, jumlah tugas terbuka, serta total tugas.
2. Klik **+ New** (khusus Manajer Proyek) untuk membuat proyek baru:
   * Isi **Name**, serta opsional **Customer**, **Project Manager**, **Start Date**, **End Date**, **Tags**, **Color**, **Company**, dan **Description**.
   * Apabila proyek disimpan tanpa tahap khusus, ERPForAll otomatis menyalin tahap baku (**New**, **In Progress**, **Done**, dan **Cancelled**, dengan dua tahap terakhir bertanda dilipat) sehingga setiap proyek memiliki urutan tahap tersendiri secara mandiri.
3. Buka **Project → Configuration → Stages** untuk menyusun tahap templat (tahap tanpa proyek) atau menyesuaikan tahap dan urutan kolom pada proyek tertentu. Buka **Project → Configuration → Tags** untuk mengelola tag unik bagi proyek dan tugas (seperti *Design*, *Operations*, atau *Customer Review*).
4. Pada formulir proyek mana pun, klik tombol pintar **Tasks** untuk membuka seluruh tugas milik proyek tersebut.

<a id="task-board-and-subtasks"></a>
## Mengelola Tugas, Tahap, Status, dan Subtugas

1. Buka **Project → Tasks** (atau **Project → My Tasks** untuk fokus pada tugas yang ditugaskan kepada akun Anda) dan beralih antara tampilan **Kanban**, **List**, **Form**, dan **Calendar**.
2. Pada tampilan **Kanban**, pilih proyek untuk menampilkan papan tugas yang dikelompokkan berdasarkan tahap milik proyek tersebut. Setiap kolom tahap menampilkan ringkasan status (**In Progress**, **Changes Requested**, **Approved**, **Done**, **Cancelled**) beserta tindakan cepat (**Open column**, **Archive column records**, **Add card**).
3. Pindahkan tugas ke tahap lain melalui **Move to...** atau dengan mengubah kolom **Stage**:
   * ERPForAll mencatat waktu perpindahan pada **Last Stage Update** secara otomatis.
   * Memindahkan tugas yang masih terbuka ke tahap baru mengembalikan statusnya ke **In Progress**, sedangkan tugas berstatus **Done** dan **Cancelled** mempertahankan status akhirnya.
   * Setiap tugas yang terikat ke suatu proyek wajib berada di salah satu tahap milik proyek tersebut; mengosongkan tahap atau memilih tahap milik proyek lain akan ditolak sistem.
   * Memindahkan tugas ke proyek lain menempatkannya di tahap terbuka pertama proyek tujuan dan menghapus kaitan dengan tonggak proyek lama. Satu tonggak hanya berlaku untuk satu proyek dan dapat dipindahkan jika tidak ada tugasnya yang tertinggal.

![Papan Kanban Project Tasks mengelompokkan tugas berdasarkan tahap alur kerja masing-masing proyek lengkap dengan penghitung status langsung dan tombol aksi kolom.](../../../assets/user-manual/project/project-tasks-kanban.webp)

4. Buka formulir tugas mana pun (misalnya *Draw the page wireframes*) untuk mengelola detail lengkap serta daftar **Subtasks**:
   * Atur **Priority** (ikon bintang untuk tugas penting), **Assignees**, **Customer**, **Deadline**, **Tags**, **Stage**, **Status**, dan **Description**.
   * Di tab **Blocked By**, cantumkan tugas yang harus selesai lebih dahulu. Selama ada yang terbuka, kartu, daftar dan formulir menampilkan tanda merah **Blocked**. Gunakan filter **Blocked** untuk menemukannya. Tanda ini hanya memberi informasi. Anda tetap bisa memindahkan atau menyelesaikan tugas.
   * Buka tab **Subtasks** untuk memecah pekerjaan menjadi subtugas. Subtugas baru yang tidak diisi proyeknya secara eksplisit otomatis mewarisi proyek dan perusahaan dari tugas induk, dimulai pada tahap pertama yang terbuka di proyek tersebut, serta mewarisi pelanggan dari tugas induk atau proyeknya. Rantai induk-anak yang saling melingkar otomatis dicegah oleh sistem.

![Formulir tugas memadukan tahap, status, penanggung jawab, tenggat waktu, tag, riwayat percakapan, serta tab Subtasks untuk memecah rincian pekerjaan.](../../../assets/user-manual/project/project-task-form.webp)

<a id="views-chatter-and-multi-company"></a>
## Kalender Tenggat, Percakapan, dan Aturan Multi-Perusahaan

* **Kalender Tenggat**: Beralih ke tampilan **Calendar** dari **Project → Tasks** untuk memantau jadwal tenggat tugas dalam rentang harian, mingguan, maupun bulanan.
* **Percakapan & Aktivitas**: Proyek maupun tugas dilengkapi panel percakapan untuk pesan tim, pengikut, jadwal aktivitas tindak lanjut, lampiran berkas, dan catatan perubahan otomatis (mencatat perubahan pada proyek, tahap, penanggung jawab, pelanggan, prioritas, status, dan tenggat waktu).
* **Proyek terbatas**. Jika **Visibility** diatur ke **Invited followers**, hanya pengikut dan manajer proyek yang dapat membuka proyek. Tambahkan **Project Manager** yang ditunjuk dan setiap orang yang memperbarui tugas sebagai pengikut. Penerima tugas yang tidak mengikuti proyek bisa membaca tugasnya dan mencatat waktu, tetapi tidak bisa mengubah tugas.
* **Visibilitas Multi-Perusahaan**:
  * Proyek atau tugas tanpa **Company** dapat dilihat lintas seluruh perusahaan.
  * Proyek yang memiliki **Company**—beserta seluruh tugas di bawahnya—hanya tampil pada perusahaan tersebut. Mengubah perusahaan suatu proyek otomatis menyelaraskan seluruh tugas di dalamnya ke perusahaan yang sama.

<a id="troubleshooting"></a>
## Mengatasi Kendala Alur Kerja Proyek

* **Tidak Dapat Membuat atau Menghapus Proyek**: Pastikan akun Anda memiliki peran **Project / Manager** pada **Settings → Users & Companies → Users**. Pengguna dengan peran **Project / User** dapat mengelola tugas dan subtugas, tetapi tidak dapat membuat atau menghapus proyek.
* **Tahap Ditolak Saat Menyimpan Tugas**: Tugas yang terhubung ke sebuah proyek wajib memakai tahap milik proyek tersebut, sedangkan tugas mandiri tanpa proyek tidak boleh memiliki tahap. Pastikan proyek sudah memiliki minimal satu tahap pada **Project → Configuration → Stages**.
* **Menu Project Tidak Muncul**: Pastikan modul `project` telah terpasang dan akun Anda tergabung minimal dalam peran **Project / User**.
