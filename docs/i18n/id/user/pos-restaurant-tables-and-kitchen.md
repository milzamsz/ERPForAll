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
source_hash: "6ec00b73b0324d27abf013382a5dc6b4961a2d0f73b9bc658f884d3751844df7"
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
* **Cashier (`point_of_sale.group_cashier`)** mengoperasikan **Restaurant → Floor & Kitchen**, mengelola **Restaurant Checks** dan memantau **Kitchen Tickets**. Semua kasir dapat melayani meja dan mengolah pesanan di sif terbuka pada mesin kasir itu, termasuk sif yang dibuka rekan kerja. Hanya kasir pemegang sif atau Retail Manager yang dapat menerima pembayaran dan menyerahkan pesanan ke sif lain.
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
4. Klik meja berstatus **Available** untuk membuka pesanan makan di tempat baru, atau klik **New Takeaway** di pojok kanan atas untuk memulai pesanan bawa pulang tanpa menempati meja. Pesanan bungkus diberi nomor berurutan per sif (*Takeaway #1*, *Takeaway #2*).
5. Klik meja berstatus **Occupied** untuk menambah pesanan susulan, mengubah jumlah porsi, memberi catatan penyajian, atau meninjau pesanan aktif melalui **Point of Sale → More → Restaurant → Restaurant Checks**. Pilih **Table Tools → Set guests** untuk mengubah jumlah tamu sebelum pembayaran. Jika pesanan memakai nama meja, namanya ikut berubah saat dipindahkan ke meja lain.
6. Produk yang memerlukan lot atau nomor seri serta paket dengan pilihan tidak tampil di menu. Jual melalui **Retail Terminal**.

![Denah Restaurant & Kitchen menampilkan area lantai, status meja tersedia dan terisi, jumlah tamu, durasi layanan, serta akses cepat ke Kitchen Display dan New Takeaway.](../../../assets/user-manual/pos/pos-restaurant-floor.webp)

<a id="hand-over-checks"></a>
### Menyerahkan pesanan terbuka ke sif berikutnya

Sif tidak bisa ditutup jika masih ada pesanan terbuka atau pesanan yang sudah dibayar tetapi belum disajikan. Jika pelanggan masih berada di restoran saat pergantian sif, ikuti langkah berikut.

1. Jadwalkan sif berikutnya pada mesin kasir yang sama.
2. Di denah meja, klik **Hand over checks**, pilih sif berikutnya lalu klik **Hand over**. Pesanan, rincian produk dan tiket dapur ikut berpindah. Struk dan uang kas tetap pada sif yang menerimanya.
3. Tutup sif saat ini lalu buka sif berikutnya. Tiket dapur tetap tersedia selama pergantian sif. Kasir berikutnya menerima pembayaran.

<a id="kitchen-display-and-tickets"></a>
## Layar Dapur dan Tiket Persiapan

1. Setiap kali staf mengirim atau memperbarui pesanan pada meja maupun pesanan bawa pulang, ERPForAll menerbitkan **Kitchen Tickets** terstruktur ke **Preparation Stations** yang sesuai.
2. Klik **Kitchen Display** pada bilah atas Restaurant & Kitchen (lengkap dengan lencana jumlah tiket aktif) atau buka **Point of Sale → More → Restaurant → Kitchen Tickets** untuk memantau pesanan masuk. Setiap tiket menampilkan nama meja atau pesanan bungkus beserta porsi yang masih diminta. Jika **Sound alerts** aktif, setiap pesanan baru membunyikan notifikasi, termasuk pesanan pertama hari itu.
3. Tim dapur dan bar menandai perkembangan penyiapan pada tiap tiket sehingga pramusaji segera mengetahui hidangan atau minuman yang siap disajikan.
4. **Send Course** juga mencetak satu lembar per stasiun. Jika gagal tercetak, lembar tetap tampil pada perangkat ini. Klik **Print again**, cetak dengan printer lain atau pilih **Dismiss**. **Print slip** pada tiket mencetak salinan bertanda duplikat.
5. Saat jumlah yang sudah dikirim ke dapur dikurangi atau pesanan dibatalkan, setiap stasiun mendapat lembar **CANCELLED** berisi porsi yang tidak perlu disiapkan.

<a id="split-bills-and-settlement"></a>
## Memisahkan Tagihan dan Menyelesaikan Pembayaran

1. Buka pesanan lalu pilih **Split & Pay**. Gunakan **Single Bill** untuk satu tagihan atau pilih cara membagi tagihan.
   * **Split by Item** menentukan jumlah tagihan dan jumlah masing-masing produk untuk tagihan kedua dan seterusnya. Tagihan pertama menampung sisanya.
   * **Split by Amount** menerima daftar nominal yang dipisahkan koma.
2. Pilih **Customer** atau **Member** untuk seluruh pesanan. Centang **Issue customer invoice** bila perlu. Pilih **Preview Bills** untuk meninjau bagian tiap tamu. Tinjau ulang setelah melakukan perubahan, termasuk saat memasukkan **Promo code**.
3. **Print bills** mencetak tiap tagihan melalui printer struk sebelum pembayaran. Lembar ini bertanda tagihan dan tidak berlaku sebagai bukti pembayaran.
4. Masukkan pembayaran semua tamu. Untuk voucer, masukkan kode dan nominal lalu pilih **Reserve Voucher** saat terhubung. **Release Voucher** atau **Cancel payment** akan melepas reservasi.
5. Pilih **Confirm Checkout** untuk melunasi seluruh tagihan sekaligus dalam satu struk. Pilih **Print split bills** untuk mencetak bagian tiap tamu beserta nomor struk. Daftar tagihan bisa dilihat di **Point of Sale → More → Restaurant → Split Bills**. Setelah lunas dan semua hidangan disajikan, status meja kembali menjadi **Available**. Struk masuk dalam total penjualan dan rekonsiliasi kas [sif berjalan](pos-registers-and-terminals.md).

<a id="troubleshooting"></a>
## Mengatasi Kendala POS Restoran

* **Lantai atau Meja Tidak Muncul**: Pastikan kasir aktif sudah memiliki minimal satu **Dining Floor** dan **Dining Table** yang diatur pada **Point of Sale → More → Restaurant**.
* **Meja Tetap Berstatus Terisi Setelah Bayar**: Tandai tiket yang sudah disajikan di **Kitchen Display**. Bila semua hidangan sudah diterima tamu, buka pesanan dan pilih **All served**. Cara ini juga berlaku bila dapur memakai tiket cetak.
* Jika **Split & Pay** tidak aktif, lihat alasan di bawah tombol. Sif mungkin dipegang kasir lain atau pesanan telah diserahkan ke sif yang belum dibuka.
* **Tombol Restaurant Tidak Tampil di Terminal POS**: Pastikan modul `pos_restaurant` sudah terpasang lalu muat ulang halaman peramban.
