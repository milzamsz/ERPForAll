---
schema: 1
id: user/pos-restaurant-tables-and-kitchen
title: "POS Restoran: Denah Meja, Layanan Meja, Pesanan Dapur, dan Pisah Tagihan"
description: "Mengatur lantai makan, meja, dan stasiun dapur, mengelola pesanan makan di tempat maupun bawa pulang pada denah meja langsung, meneruskan tiket dapur, serta menyelesaikan tagihan terpisah."
audience: "functional"
kind: "task"
module: "pos_restaurant"
version: "next"
lang: "id"
source_hash: "92837765313cac1f78872b5a94d3481a3a15b6f39d6e429f5a8da1e2bf7cf57d"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# POS Restoran: Denah Meja, Layanan Meja, Pesanan Dapur, dan Pisah Tagihan

Modul **POS Restaurant** (`pos_restaurant`) memperluas **Point of Sale** dengan denah lantai ruang makan, pelacakan keterisian meja, pesanan bawa pulang, tiket persiapan dapur, tagihan meja bersama, dan penyelesaian pisah tagihan.

<a id="before-starting"></a>
## Prasyarat dan Peran

* Pastikan modul `point_of_sale` dan `pos_restaurant` sama-sama terpasang, serta tersedia shift yang sedang terbuka pada kasir restoran di perusahaan aktif.
* **Cashier (`point_of_sale.group_cashier`)**: Mengoperasikan **Restaurant → Floor & Kitchen**, mengelola **Restaurant Checks**, memantau **Kitchen Tickets**, dan membuat **Split Bills**.
* **Retail Manager (`point_of_sale.group_manager`)**: Mengatur **Dining Floors**, **Dining Tables**, dan **Preparation Stations** melalui **Point of Sale → More → Restaurant**.

<a id="floors-tables-and-stations"></a>
## Mengatur Lantai Makan, Meja, dan Stasiun Persiapan

Sebelum layanan dimulai, Manajer Ritel menyiapkan tata letak restoran melalui **Point of Sale → More → Restaurant**:

1. **Dining Floors**: Buat satu atau beberapa area lantai (misalnya *Ruang Makan Utama*, *Teras*, atau *Pojok Kopi*) yang terhubung ke mesin kasir restoran.
2. **Dining Tables**: Tambahkan meja pada setiap lantai lengkap dengan nama/nomor meja dan kapasitas kursi (seperti *Meja Kopi 01*, *Meja Kopi 02*, kapasitas 2 kursi).
3. **Preparation Stations**: Tentukan stasiun dapur atau bar (misalnya *Dapur Panas*, *Bar / Kopi*) agar setiap baris pesanan diteruskan ke antrean persiapan yang tepat.

<a id="arrange-tables"></a>
### Menata meja

Manajer bisa menyiapkan denah sebelum membuka shift. Di **Restoran & Dapur**, pilih lantai lalu tekan **Atur meja**. Seret meja ke posisi yang diinginkan, atau pilih meja lalu ketuk tempat kosong. Aktifkan **Ikuti kisi** untuk merapikan barisan. Tarik sudut meja atau isi lebar dan tingginya. Meja bulat dan persegi selalu memiliki sisi yang sama panjang. Untuk meja panjang, pilih persegi panjang atau oval.

Isi **Kursi** dengan kapasitas 1 hingga 1.000 orang. **Urungkan** membatalkan perubahan terakhir. **Simpan denah** memperbarui posisi, ukuran, bentuk, dan kapasitas sekaligus. Pesanan aktif tetap di meja semula dan jumlah tamunya tetap sama. Tekan **Batalkan** untuk membuang semua perubahan yang belum disimpan. Kasir bisa membuka ulang terminal untuk melihat denah terbaru.

Di ponsel, tekan **Pesanan** atau **Menu** untuk berganti tampilan. Buka **Menu POS** untuk mengakses fungsi kasir lainnya.

<a id="floor-plan-and-table-service"></a>
## Mengoperasikan Denah Meja Langsung dan Pesanan Meja

1. Buka **Point of Sale → More → Restaurant → Floor & Kitchen** (atau klik tombol **Restaurant** langsung dari bilah atas Terminal POS).
2. Beralih antarlantai pada bilah lantai di bagian atas dan pantau penghitung langsung untuk meja **Available** dan **Occupied**.
3. Setiap kartu meja menampilkan kapasitas kursi atau jumlah tamu aktif, status (**Available** atau **Occupied**), serta durasi meja terisi (misalnya `Occupied · 5h 12m`).
4. Klik meja berstatus **Available** untuk membuka pesanan makan di tempat baru, atau klik **New Takeaway** di pojok kanan atas untuk memulai pesanan bawa pulang tanpa menempati meja.
5. Klik meja berstatus **Occupied** untuk menambah pesanan susulan, mengubah jumlah porsi, memberi catatan penyajian, atau meninjau pesanan aktif melalui **Point of Sale → More → Restaurant → Restaurant Checks**.

![Denah Restaurant & Kitchen menampilkan area lantai, status meja tersedia dan terisi, jumlah tamu, durasi layanan, serta akses cepat ke Kitchen Display dan New Takeaway.](../../../assets/user-manual/pos/pos-restaurant-floor.webp)

<a id="kitchen-display-and-tickets"></a>
## Layar Dapur dan Tiket Persiapan

1. Setiap kali staf mengirim atau memperbarui pesanan pada meja maupun pesanan bawa pulang, ERPForAll menerbitkan **Kitchen Tickets** terstruktur ke **Preparation Stations** yang sesuai.
2. Klik **Kitchen Display** pada bilah atas Restaurant & Kitchen (lengkap dengan lencana jumlah tiket aktif) atau buka **Point of Sale → More → Restaurant → Kitchen Tickets** untuk memantau pesanan masuk.
3. Tim dapur dan bar menandai perkembangan penyiapan pada tiap tiket sehingga pramusaji segera mengetahui hidangan atau minuman yang siap disajikan.

<a id="split-bills-and-settlement"></a>
## Memisahkan Tagihan dan Menyelesaikan Pembayaran

1. Ketika tamu pada satu meja ingin membayar secara terpisah, buka tagihan aktif lalu buat **Split Bills** (juga dapat diakses melalui **Point of Sale → More → Restaurant → Split Bills**) untuk membagi item atau porsi per tamu.
2. Setiap tagihan terpisah dibayarkan dalam mata uang resmi kasir melalui **Retail Terminal** (klik **Retail Terminal** pada bilah atas Restaurant & Kitchen kapan saja untuk kembali ke layar pembayaran).
3. Setelah seluruh tagihan pada suatu meja lunas, status meja otomatis kembali menjadi **Available** pada denah lantai, dan seluruh struk tercatat dalam total penjualan serta rekonsiliasi kas shift berjalan (lihat [Point of Sale: Kasir, Shift, Terminal Penjualan, dan Rekonsiliasi Kas](pos-registers-and-terminals.md)).

<a id="troubleshooting"></a>
## Mengatasi Kendala POS Restoran

* **Lantai atau Meja Tidak Muncul**: Pastikan kasir aktif sudah memiliki minimal satu **Dining Floor** dan **Dining Table** yang diatur pada **Point of Sale → More → Restaurant**.
* **Meja Tetap Berstatus Terisi Setelah Bayar**: Buka **Restaurant Checks** dan periksa apakah masih terdapat pecahan tagihan yang belum dibayar atau tagihan meja yang belum ditutup.
* **Tombol Restaurant Tidak Tampil di Terminal POS**: Pastikan modul `pos_restaurant` sudah terpasang lalu muat ulang halaman peramban.
