---
schema: 1
id: user/configure-your-workspace
title: "Mengatur Ruang Kerja, Discuss, Email Keluar, dan Asisten AI"
description: "Mengatur konfigurasi modul, mengelola pengguna, kata sandi, SSO, dan perusahaan, berkolaborasi lewat Discuss, Aktivitas Chatter, dan email keluar, serta memakai Asisten AI secara aman."
audience: "functional"
kind: "task"
module: "base"
version: "next"
lang: "id"
source_hash: "b78507e0d9a7b46a2b2e2577e3118d4c268d226f4842fe94c9f30e4a3e8946b4"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Mengatur Ruang Kerja, Discuss, Email Keluar, dan Asisten AI

Gunakan pemilih perusahaan untuk menentukan data perusahaan mana yang Anda lihat dan ubah. Buka **Settings** untuk mengatur opsi global maupun per perusahaan, mengelola pengguna, kata sandi, SSO, dan hak akses, berkolaborasi bersama tim melalui **Discuss**, **Chatter**, **Aktivitas**, dan **Email Keluar**, serta menggunakan **AI Assistant** bawaan.

<a id="before-starting"></a>
## Prasyarat dan Peran Akses

Sebelum mengubah konfigurasi atau mengelola pengguna, pastikan peran akses Anda memadai:

* **Settings Administration**: Diperlukan untuk mengubah pengaturan global dan per perusahaan, mengelola pengguna, perusahaan, grup akses, nomor urut (sequence), dan parameter teknis.
* **Internal User**: Dapat melihat dokumen pada perusahaan yang diberikan, berpindah perusahaan aktif, mengatur preferensi pribadi (**My preferences**), menulis catatan di chatter, dan memakai Asisten AI bila penyedia AI sudah dikonfigurasi.
* **Penugasan Perusahaan Aktif**: Setiap pengguna harus terhubung minimal ke satu perusahaan aktif untuk membuat dokumen yang bergantung pada perusahaan.

<a id="find-module-settings"></a>
## Menemukan dan Mengubah Pengaturan Modul

Anda dapat membuka pengaturan dari aplikasi **Settings** atau langsung lewat **Configuration → Settings** di dalam Akuntansi, Pembelian, Penjualan, atau Inventaris:

1. Buka **Settings** dari pemilih aplikasi.
2. Pada bilah kiri, pilih aplikasi yang ingin dikonfigurasi (`Settings`, `Accounting`, `Purchase`, `Sales`, `Inventory`, `Reporting`, `Notes`, `Web`, serta tema yang terpasang).
3. Gunakan kolom **Search settings** di bagian atas untuk mencari opsi konfigurasi; hapus kata pencarian atau tekan **Escape** untuk menampilkan kembali semua blok.
4. Pilih cakupan pengaturan:
   * **Current company**: Perubahan hanya berlaku untuk perusahaan yang aktif di pojok kanan atas.
   * **Global settings**: Perubahan berlaku untuk seluruh database.
5. Aktifkan kotak centang atau ubah nilainya, lalu klik **Save** (`Alt+S`). Klik **Discard** (`Alt+J`) untuk membatalkan perubahan yang belum disimpan.

![General Settings memungkinkan administrator mengatur opsi per perusahaan maupun global untuk setiap aplikasi.](../../../assets/user-manual/getting-started/general-settings.webp)

<a id="manage-users-and-companies"></a>
## Mengelola Pengguna, Hak Akses, dan Perusahaan

Dari menu atas **Settings**, buka **Users & Companies**:

1. **Users** (**Settings → Users & Companies → Users**): Membuat akun pengguna internal, menetapkan perusahaan yang diizinkan, perusahaan bawaan, serta peran akses per aplikasi (misalnya Accounting Read-Only vs Accountant, Purchase User vs Administrator, HR User vs Officer).
2. **Companies** (**Settings → Users & Companies → Companies**): Mengelola nama hukum, mata uang utama, alamat, NPWP/Tax ID, logo, dan hierarki induk/anak untuk struktur multi-perusahaan.
3. **Groups** (**Settings → Users & Companies → Groups**): Meninjau grup fitur seperti Pelacakan Lot & Nomor Seri, Budgeting & AVC, atau Konsolidasi Grup.
4. **Preferensi Pribadi, Konfirmasi Identitas & Ubah Kata Sandi**:
   * Klik nama profil Anda di pojok kanan atas lalu pilih **My preferences** untuk mengganti bahasa antarmuka, tema terang/gelap/sistem, preferensi notifikasi, atau kata sandi.
   * Tindakan keamanan sensitif menampilkan dialog **Confirm identity** khusus lengkap dengan tombol tampilkan/sembunyikan kata sandi.
   * Administrator yang mereset akun lewat **Users → Reset passwords** melihat setiap akun terpilih pada kotak terpisah berlabel; mengosongkan kolom kata sandi akun tertentu membiarkan kata sandinya tidak berubah.
5. **Penyedia Identitas SSO & Koneksi MCP**: Administrator pengaturan dapat mengonfigurasi penyedia single sign-on **OpenID Connect (OIDC)** (lengkap dengan diagnostik bawaan), mengaudit sesi pengguna aktif, dan meninjau **MCP Connections** terdelegasi di **Settings → Technical**.

![Daftar Users menampilkan seluruh akun aktif, identitas login, dan cakupan perusahaan masing-masing.](../../../assets/user-manual/getting-started/users-list.webp)

<a id="switch-active-company"></a>
## Berpindah Perusahaan dan Menjaga Suntingan

Pada database multi-perusahaan, ganti atau gabungkan konteks perusahaan dari pojok kanan atas:

1. Klik nama perusahaan aktif pada bilah atas kanan.
2. Klik langsung nama perusahaan untuk berpindah ke satu perusahaan, atau centang beberapa perusahaan sekaligus untuk melihat data lintas anak perusahaan.
3. Klik **Confirm** untuk memuat ulang ruang kerja sesuai cakupan perusahaan yang dipilih.
4. **Pelindung Perubahan Belum Disimpan**: Jika ada suntingan yang belum disimpan di form, sistem menampilkan dialog untuk **Remain** (tetap mengedit) atau **Discard** (batalkan suntingan lalu pindah perusahaan).

<a id="preserve-chat-and-chatter"></a>
## Berkolaborasi di Chatter, Aktivitas, Discuss, dan Email Keluar

<a id="chatter-and-activities"></a>
### Chatter Dokumen & Aktivitas Terjadwal
Setiap dokumen bisnis utama (**Contacts**, Faktur, PO, SO, Transfer Gudang, Karyawan) dilengkapi panel **Chatter**:

* **Log note**: Mencatat memo internal yang hanya terlihat oleh pengguna internal (misalnya alasan penahanan kredit atau keterlambatan gudang).
* **Send message**: Mengirim pesan kepada pengikut dokumen sekaligus melampirkan berkas pendukung melalui unggah HTTP streaming (hingga 128 MiB per berkas secara bawaan, lengkap dengan pembatalan unggah dan pesan galat yang rapi).
* **Activity**: Menjadwalkan tindak lanjut (telepon, email, rapat, tugas, dengan atau tanpa tenggat waktu) langsung pada dokumen mana pun—termasuk Kontak—dan memantau tugas mendatang maupun terlambat dari ikon jam (**Activities**) di bilah atas.
* **Jejak Audit & Perubahan**: Perpindahan status dan perubahan field penting (seperti konfirmasi, posting, atau perubahan atasan) tercatat kronologis pada chatter agar mudah diaudit.

![Chatter dokumen menyimpan catatan internal, lampiran, aktivitas terjadwal, dan riwayat perubahan field secara kronologis.](../../../assets/user-manual/getting-started/chatter-log-note.webp)

<a id="discuss-workspace"></a>
### Ruang Kerja Discuss & Obrolan Cepat
Klik **Discuss** pada bilah navigasi atas (atau buka **Discuss** dari App Switcher) untuk perpesanan internal yang tersinkronisasi dengan pop-up obrolan cepat pada sesi dan perusahaan aktif Anda:

* **Pesan Langsung & Kanal Grup**: Klik **New message** lalu pilih satu rekan kerja untuk obrolan langsung, atau pilih beberapa rekan sekaligus dan beri nama grup.
* **Saved & Notifications**: Tandai pesan penting ke daftar **Saved**, lalu buka **Notifications** untuk melompat langsung ke percakapan atau dokumen bisnis terkait sesuai hak akses Anda.

![Ruang kerja Discuss menyatukan percakapan langsung, kanal grup, pesan belum dibaca, pesan tersimpan, dan notifikasi dokumen dalam satu tampilan.](../../../assets/user-manual/getting-started/discuss-workspace.webp)

<a id="outbound-email"></a>
### Mengirim Dokumen & Email Eksternal
* **Email Eksternal dari Chatter**: Pengguna dengan hak tulis pada dokumen dapat mengklik **Email…** di Chatter, memilih kontak penerima atau mengetik alamat email, melampirkan berkas dari dokumen tersebut, lalu mengklik **Queue email**.
* **Kirim Penawaran & Faktur via Email**: **Quotations** (draf/terkonfirmasi) dan **Customer Invoices** terposting menyediakan **Send by Email** yang otomatis melampirkan PDF dokumen terformat. Gunakan **Preview PDF** untuk memeriksa PDF persis sebelum masuk antrean kirim (jika dokumen diubah setelah pratinjau, buang draf lalu buka ulang agar PDF diperbarui).
* **Template Email, SMTP Relay & Kesehatan Antrean**: Administrator mengatur relay SMTP per perusahaan, menyunting **Document Email Templates** (mendukung placeholder `{document}` dan `{total}` sesuai bahasa penerima), serta memantau status pengiriman atau mencoba ulang pesan melalui **Settings → Technical → Mail → Outgoing Email / Outgoing Mail Queue**.

<a id="ai-workspace-safe-drafts"></a>
## Menggunakan AI Assistant, Canvas Studio, Saved Insights, dan Implementation Projects

Saat administrator telah mengonfigurasi penyedia AI di **Settings → Technical → AI**, pengguna berwenang dapat membuka **AI Assistant** dari bilah samping atau ikon dock di bilah atas:

1. **Percakapan & Balasan Terformat**: Buka **AI Assistant → Open AI Assistant** (atau dock samping mengambang) lalu tulis pertanyaan pada **Ask a question or describe a task…** (`Enter` untuk mengirim, `Shift+Enter` untuk baris baru). Balasan asisten ditampilkan dengan pemformatan terstruktur (judul, daftar, tabel, blok kode), tetap terikat pada akun dan perusahaan aktif Anda, serta menawarkan aksi ERP sesuai peran akses Anda.
2. **Canvas Studio**: Bekerja berdampingan dengan percakapan di **Canvas Studio** (tersedia **Enter focus mode** untuk layar penuh) menggunakan kartu pemula bawaan—**Analyze a trend**, **Draft a brief**, **Plan a rollout**, **Build a pivot**, **Prepare slides**, dan **Map a workflow**—untuk menyusun laporan, ringkasan, pivot, maupun alur visual langsung dari data ERP.
3. **Saved Insights** (**AI Assistant → Saved Insights**): Simpan laporan dan dasbor Canvas agar dapat dibuka ulang kapan saja, dan bagikan secara opsional ke grup akses tertentu lewat **Share with group**.
4. **Implementation Projects & Steps** (**AI Assistant → Implementation Projects / Implementation Steps**): Merencanakan serta melacak tahapan proyek implementasi beserta penanggung jawabnya lintas departemen.
5. **Kebijakan Draf Aman**: Asisten AI sepenuhnya mematuhi hak akses ERP Anda dan tidak pernah memposting jurnal atau mengonfirmasi pesanan secara otomatis. Setiap usulan draf dokumen dibuka di form ERP standar untuk Anda tinjau dan simpan sendiri.

![Ruang kerja penuh AI Assistant memadukan percakapan terformat, kartu pemula Canvas Studio, Saved Insights, dan Implementation Projects sesuai konteks perusahaan aktif.](../../../assets/user-manual/getting-started/ai-assistant-canvas.webp)

<a id="failure-recovery"></a>
## Menangani Kegagalan Validasi dan Simpan

* **Penandaan Field Wajib**: Jika Anda mengklik **Save** saat field wajib masih kosong, form akan menyorot field tersebut dan memindahkan fokus otomatis ke field pertama yang bermasalah. Lengkapi nilainya lalu klik **Save** kembali.
* **Gangguan Jaringan Saat Menyimpan**: Bila koneksi terputus saat menyimpan, muat ulang halaman terlebih dahulu untuk memastikan apakah data sudah tersimpan sebelum mengirim ulang agar tidak terjadi duplikasi.
* **Penolakan Akses**: Jika suatu menu atau tombol ditolak karena izin, periksa perusahaan aktif di pojok kanan atas serta peran pengguna di **Settings → Users & Companies → Users**.
