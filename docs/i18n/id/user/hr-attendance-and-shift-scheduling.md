---
schema: 1
id: user/hr-attendance-and-shift-scheduling
title: "Absensi Karyawan, Koreksi Kehadiran, dan Penjadwalan Shift (Kalender & Gantt)"
description: "Mencatat jam masuk dan pulang lewat My Attendance, meninjau serta mengoreksi absensi terlewat dengan jejak audit lengkap, dan menyusun jadwal shift karyawan pada tampilan Calendar dan Gantt."
audience: "functional"
kind: "task"
module: "hr"
version: "next"
lang: "id"
source_hash: "3a3a1d91192d75f2a8d5024502be6700db9312d57599a44f13c1532924d418c1"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Absensi Karyawan, Koreksi Kehadiran, dan Penjadwalan Shift (Kalender & Gantt)

Aplikasi **Employees** (`hr` bersama `web_gantt`) menyediakan pencatatan kehadiran mandiri bagi karyawan, koreksi absensi SDM yang tercatat dalam jejak audit, serta penjadwalan shift tim secara interaktif pada tampilan **Calendar**, **Gantt**, **List**, dan **Form**.

<a id="before-starting"></a>
## Prasyarat dan Peran

* **Pengguna Internal (Karyawan)**: Setiap staf memerlukan data karyawan aktif yang tertaut ke akun penggunanya pada perusahaan terpilih untuk mencatat kehadiran di **Employees → Attendance → My Attendance**, melihat riwayat pribadi, serta membuka **Shift Schedule**.
* **HR Officer (`hr.group_hr_user`)**: Membuka **Employees → Attendance → Attendance Records**, **Add Missing Attendance**, dan **Correction History**, serta mengelola jadwal shift tim pada **Employees → Shift Schedule**.
* **HR Manager (`hr.group_hr_manager`)**: Memiliki seluruh wewenang HR Officer ditambah pengaturan **Working Schedules** dan konfigurasi SDM pada **Employees → Configuration**.

<a id="my-attendance-self-service"></a>
## Mencatat Masuk dan Pulang di My Attendance

1. Buka **Employees → More → Attendance → My Attendance** (atau **Employees → Attendance → My Attendance**).
2. Periksa kartu **Attendance clock** yang menampilkan status saat ini (**Currently checked out** atau sedang masuk kerja), lalu klik **Check in** saat memulai kerja dan **Check out** saat selesai.
   * Shift kerja dapat melintasi tengah malam. Seluruh stempel waktu disimpan dalam UTC dan ditampilkan mengikuti zona waktu pilihan pengguna.
   * Pencatatan baru berlaku setelah transaksi berkomit di server. Apabila koneksi terputus di tengah pengiriman, klik **Retry check-in** atau **Retry check-out** di tab yang sama (memuat ulang halaman tetap menyimpan permintaan idempoten bagi pengguna dan perusahaan tersebut) sehingga tidak pernah terjadi catatan ganda.
3. Gulir ke **My recent attendance** dan gunakan tombol **Previous** / **Next** untuk menelusuri riwayat jam masuk dan pulang Anda per halaman. Staf reguler hanya dapat melihat data kehadirannya sendiri.

![My Attendance menyediakan tombol mandiri Check in dan Check out beserta daftar riwayat kehadiran karyawan berhalaman.](../../../assets/user-manual/hr/hr-my-attendance.webp)

<a id="attendance-records-and-corrections"></a>
## Meninjau Catatan Kehadiran dan Koreksi Beraudit

HR Officer dan HR Manager memantau kehadiran seluruh karyawan melalui **Employees → Attendance**:

1. **Attendance Records**: Pantau catatan masuk dan pulang seluruh staf bersama kartu indikator langsung **Currently checked in** serta penyaring periode (`Last 7 days`, dan lainnya). Catatan masuk tanpa jam pulang menandakan shift yang masih terbuka.
2. **Mengoreksi Catatan Kehadiran**: Buka baris kehadiran lalu pilih **Correct attendance** untuk memperbaiki jam yang keliru atau melengkapi jam pulang yang terlewat.
3. **Add Missing Attendance** (**Employees → Attendance → Add Missing Attendance**): Tambahkan satu rentang kerja utuh apabila karyawan lupa mencatat masuk sekaligus pulang.
4. **Membatalkan interval yang salah**. Jika nama karyawan atau hari kehadiran keliru, buka interval, pilih **Correct attendance**, masukkan alasan lalu klik **Void attendance**. Interval tetap tersimpan dalam riwayat tetapi tidak ikut dihitung, termasuk dalam penggajian. Untuk melihatnya di **Attendance Records**, hapus filter **Without voided records**. Mengoreksi interval yang dibatalkan membuatnya dihitung kembali.
5. **Validasi & Jejak Audit**
   * Setiap koreksi wajib menyertakan alasan tertulis pada kolom **Reason**.
   * ERPForAll membatasi maksimal satu shift terbuka per karyawan dan menolak rentang waktu yang saling tumpang tindih (shift baru boleh dimulai tepat pada menit berakhirnya shift sebelumnya).
   * Apabila data kehadiran berubah ketika dialog koreksi sedang terbuka, sistem meminta Anda membuka ulang dialog agar perubahan lama tidak menimpa data terbaru.
   * Buka **Employees → Attendance → Correction History** untuk mengaudit siapa yang melakukan koreksi, waktu perubahan, alasan, serta jam sebelum dan sesudah koreksi.

![Attendance Records memberi petugas SDM penghitung langsung Currently checked in serta tabel catatan jam masuk dan pulang karyawan yang dapat disaring.](../../../assets/user-manual/hr/hr-attendance-records.webp)

<a id="shift-schedule-calendar-and-gantt"></a>
## Merencanakan Shift Karyawan dengan Tampilan Calendar dan Gantt

Buka **Employees → Shift Schedule** (juga tersedia di **Employees → More → Shift Schedule**) untuk melihat dan menyusun penugasan shift tim lintas empat tampilan yang saling tersinkronisasi:

1. **Tampilan Calendar**: Tinjau jadwal shift dalam mode **Day**, **Week**, atau **Month** lengkap dengan kalender mini dan daftar penyaring **Employee** di sisi kanan agar penyusun jadwal dapat menyaring staf tertentu atau memantau seluruh tim sekaligus.

![Shift Schedule tampilan Calendar menampilkan blok shift mingguan karyawan lengkap dengan kalender mini dan penyaring karyawan di panel kanan.](../../../assets/user-manual/hr/hr-shift-calendar.webp)

2. **Tampilan Linimasa Gantt**: Klik ikon **Gantt** pada pengalih tampilan untuk memantau jadwal banyak karyawan secara horizontal pada skala **Day**, **Week**, atau **Month**:
   * **Jalur Karyawan Berkode Warna**: Setiap baris karyawan memiliki warna palet berbeda, lencana jumlah jadwal, serta pil jam ringkas (seperti `01–09`, `23–07`, `02–10`) yang terbaca utuh tanpa terpotong ataupun meluap ke luar batas linimasa.
   * **Sub-Baris Sejajar 1:1**: Klik tanda panah pada baris karyawan mana pun—atau klik **Expand all** / **Collapse all** di bilah alat—untuk membuka satu sub-baris sejajar bagi setiap jadwal tepat berhadapan dengan batang waktunya.
   * **Navigasi & Pencarian Cepat**: Gunakan tombol `<`, **Today**, `>`, pemilih tanggal, **Find Employee...**, penanda akhir pekan, serta kolom **Today** tersorot (atau penanda per 2 jam rata kiri pada tampilan **Day**) untuk memeriksa jadwal secara presisi.
   * Klik pil shift mana saja untuk langsung membuka **Shift Form**, atau beralih ke tampilan **List** untuk peninjauan berbentuk tabel.

![Shift Schedule tampilan Gantt menyelaraskan setiap jadwal karyawan yang diperluas secara 1:1 dengan pil jam ringkas berkode warna, sorotan akhir pekan dan hari ini setinggi penuh, serta tombol Expand all.](../../../assets/user-manual/hr/hr-shift-gantt.webp)

<a id="troubleshooting"></a>
## Mengatasi Kendala Absensi dan Penjadwalan Shift

* **My Attendance Menolak Check-In**: Pastikan akun pengguna Anda sudah ditautkan ke data karyawan aktif pada perusahaan yang sedang dipilih melalui tab **Settings** di **Employees → Management**.
* **Koreksi Ditolak Karena Tumpang Tindih**: Periksa **Attendance Records** apakah masih ada shift terbuka atau rentang waktu yang beririsan bagi karyawan tersebut; tutup atau sesuaikan catatan yang berbenturan terlebih dahulu. Interval yang dibatalkan tetap menempati rentang waktunya. Koreksi interval itu agar tidak perlu menambah interval baru.
* **Jam Shift Berbeda dengan Jam Lokal**: Seluruh waktu disimpan dalam UTC dan ditampilkan mengikuti zona waktu peramban atau profil pengguna (terlihat di samping judul bulan pada bilah Gantt). Periksa zona waktu akun Anda pada **User Menu → Preferences**.
