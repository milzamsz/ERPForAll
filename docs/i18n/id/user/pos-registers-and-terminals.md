---
schema: 1
id: user/pos-registers-and-terminals
title: "Point of Sale: Kasir, Shift, Terminal Penjualan, dan Rekonsiliasi Kas"
description: "Mengelola mesin kasir dari Point of Sale Dashboard, menjalankan shift kasir di terminal web, memproses pembayaran, retur, dan mutasi kas, merekonsiliasi selisih tutup shift, serta meninjau struk luring terlambat."
audience: "functional"
kind: "task"
module: "point_of_sale"
version: "next"
lang: "id"
source_hash: "0d76fd338aee018b072c40b26c914c7bd4a00ce9538670b8d3919e6fda2876ea"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Point of Sale: Kasir, Shift, Terminal Penjualan, dan Rekonsiliasi Kas

Aplikasi **Point of Sale** (`point_of_sale`) mendukung operasional konter ritel secara menyeluruh, mulai dari pengaturan mesin kasir dan pembukaan shift, pemindaian kode batang di terminal kasir, pembayaran terpisah, retur pelanggan, mutasi kas laci, rekonsiliasi penutupan shift, hingga sinkronisasi perangkat cabang.

<a id="before-starting"></a>
## Prasyarat dan Peran Point of Sale

* **Cashier (`point_of_sale.group_cashier`)**: Membuka **Point of Sale → Dashboard**, menjalankan **Terminal**, bekerja pada shift yang ditugaskan, menjual produk, menerapkan kartu anggota dan kupon, mencatat pembayaran, serta mencatat kas masuk atau kas keluar.
* **Customer Service Returns (`point_of_sale.group_returns`)**: Memperluas peran **Cashier** dengan wewenang memproses retur barang dan pengembalian dana pelanggan.
* **Retail Manager (`point_of_sale.group_manager`)**: Memperluas wewenang retur dengan akses penuh ke **Registers**, **Payment Methods**, peninjauan **Late Receipts**, **Promotions**, **Membership**, **Network Settlements**, serta seluruh laporan pada **Point of Sale → Reporting**.
* **Register Event Reader (`point_of_sale.group_event_reader`)**: Peran integrasi khusus baca-saja bagi layanan perantara cabang atau penerima aliran kejadian kasir tanpa wewenang menjalankan perintah transaksi POS.

<a id="dashboard-and-registers"></a>
## Memulai dari Point of Sale Dashboard dan Pengaturan Kasir

Mengklik **Point of Sale** langsung membuka **Point of Sale Dashboard** (`Point of Sale → Dashboard`) yang menampilkan satu kartu ringkasan operasional untuk setiap mesin kasir pada perusahaan aktif:

1. Periksa status setiap kasir (**Open** atau tertutup), kasir bertugas, **Sales today**, **Refunds today**, serta **Last closing variance**.
2. Buka **Point of Sale → Configuration → Registers** (khusus Manajer Ritel) untuk mengatur kode gerai, jurnal penjualan, gudang/lokasi stok, pelanggan bawaan, mata uang, metode pembayaran yang diizinkan, serta daftar akun **Middleware event readers**.
3. Buka **Point of Sale → Configuration → Payment Methods** untuk menentukan metode pembayaran (seperti tunai, kartu debit/kredit, atau QRIS/transfer bank) beserta akun penyelesaiannya.

![Point of Sale Dashboard merangkum mesin kasir aktif, status shift berjalan, penjualan harian, pengembalian dana harian, serta selisih tutup kas terbaru.](../../../assets/user-manual/pos/pos-dashboard.webp)

<a id="terminal-sales-and-payments"></a>
## Melayani Transaksi di Terminal Web Kasir

1. Buka **Point of Sale → Terminal** (atau buka langsung dari kartu kasir pada dasbor) dan pastikan nama kasir serta shift aktif pada bilah atas sudah benar.
2. Gunakan tab mode di bagian atas untuk beralih antara **Sell**, **Returns**, **Cash & Close**, **Sync Queue**, **Devices**, **Restaurant** (apabila `pos_restaurant` terpasang), dan **Fullscreen**:
   * **Menambahkan Barang**: Pindai kode batang atau cari nama/kode produk pada bilah pencarian, atau klik ubin produk langsung. Beralih antara mode pencarian **Product**, **Card**, dan **Voucher** di sebelah kolom pencarian.
   * **Menautkan Pelanggan, Anggota, atau Kode Promo**: Pada panel keranjang di sisi kanan, pilih **Customer** atau **Member**, lalu masukkan **Promo code** bila ada agar potongan kampanye terhitung sebelum pembayaran.
   * **Menahan atau Mengosongkan Keranjang**: Klik **Hold Draft** untuk menahan keranjang sementara saat melayani pembeli berikutnya, atau klik **Clear Cart** untuk mengosongkan keranjang yang belum dibayar.
3. Klik **Pay** untuk memilih satu atau beberapa metode pembayaran, memeriksa nominal bayar dan kembalian, lalu menyelesaikan struk. Setelah transaksi tersimpan, ERPForAll mencatat struk, memperbarui antrean stok dan akuntansi, serta menampilkan ringkasan struk.

![Terminal web Point of Sale memadukan pencarian kode batang dan katalog produk dengan kontrol keranjang, pencarian anggota, kode promo, dan pembayaran satu klik.](../../../assets/user-manual/pos/pos-terminal.webp)

<a id="shifts-cash-and-returns"></a>
## Mengelola Shift, Mutasi Kas, Retur, dan Penutupan Shift

1. **Shifts** (**Point of Sale → Operations → Shifts**): Tinjau seluruh shift terjadwal, terbuka, dan tertutup beserta kasir, waktu mulai, **Sales**, **Refunds**, dan **Cash Difference**.
2. **Cash Movements** (**Point of Sale → Operations → Cash Movements** atau tab **Cash & Close** di terminal): Catat setoran modal awal (kas masuk) dan penarikan kas (kas keluar/setor brankas) disertai keterangan agar saldo kas yang diharapkan selalu dapat diaudit.
3. **Receipts & Payments** (**Point of Sale → Operations → Receipts** dan **Payments**): Periksa struk yang telah lunas, rincian baris barang, promo yang berlaku, serta rincian metode pembayaran.
4. **Retur & Pengembalian Dana** (memerlukan peran **Customer Service Returns** atau **Retail Manager**): Gunakan tab **Returns** di terminal untuk mencari struk asal, memilih jumlah barang yang dikembalikan, dan menyelesaikan pengembalian dana secara tertib.
5. **Penutupan Shift**: Pada tab **Cash & Close**, masukkan hasil penghitungan fisik uang tunai untuk menghitung **Cash Difference** terhadap saldo kas tercatat lalu memposting jurnal penutupan shift.

![Shift Overview melacak setiap shift kasir dalam status Scheduled, Open, dan Closed lengkap dengan total penjualan, retur, dan selisih kas.](../../../assets/user-manual/pos/pos-shifts.webp)

<a id="offline-replay-and-branch-integration"></a>
## Struk Luring Terlambat, Pengiriman Ulang Tunai, dan Integrasi Cabang

* **Pengiriman Ulang Tunai Luring & Late Receipts**: Apabila layanan cabang mengirimkan struk tunai luring setelah shift asalnya terlanjur ditutup, ERPForAll menampung struk tersebut di **Point of Sale → Operations → Late Receipts** agar ditinjau Manajer Ritel tanpa mengubah shift yang sudah ditutup secara diam-diam. Menyetujui struk terlambat akan menyelesaikannya secara rapi ke dalam shift aktif yang terbuka.
* **Jurnal Kejadian Kasir**: Setiap mesin kasir menerbitkan urutan kejadian bisnis yang sudah berkomit (`shift.opened`, `shift.closed`, `cash.moved`, `receipt.review_required`, `receipt.paid`, `receipt.refunded`) bagi akun **Register Event Reader** yang berwenang.
* **Kredensial Kasir Terbatas**: Administrator sistem dengan peran **Retail Manager** dapat menerbitkan kunci API khusus berbatas waktu dan terikat pada satu shift untuk perangkat perantara cabang, sehingga perangkat konter tidak pernah menggunakan kredensial administrator.

<a id="reporting-and-configuration"></a>
## Pelaporan Point of Sale

Manajer Ritel dapat memantau kinerja gerai melalui **Point of Sale → Reporting**:

* **Retail Sales**: Menganalisis penjualan bersih, volume, dan nilai rata-rata keranjang per kasir, shift, dan produk.
* **Supplier Sell-out**: Melacak penjualan produk dikelompokkan berdasarkan pemasok untuk kebutuhan pengisian ulang stok dan evaluasi rabat.
* **Tender Analysis**: Membandingkan komposisi pembayaran antar tunai, kartu, kupon, dan metode digital.
* **Cash Variances**: Mengaudit kelebihan maupun kekurangan kas per shift lintas kasir dan gerai.
* **Returns and Refunds**: Meninjau jumlah, nilai, dan alasan retur pelanggan.
* **Promotion Usage**: Mengukur dampak potongan harga dan jumlah penukaran kampanye (lihat [Promosi, Kartu Anggota, Hadiah, dan Kupon](pos-promotions-and-membership.md)).

<a id="troubleshooting"></a>
## Mengatasi Kendala Point of Sale

* **Terminal Tidak Dapat Menyelesaikan Penjualan**: Pastikan kasir memiliki shift berstatus **Open** atas nama pengguna aktif pada perusahaan yang dipilih, serta indikator **Online** berwarna hijau (atau periksa **Sync Queue** saat koneksi baru pulih).
* **Tab Returns Tidak Tersedia**: Pemrosesan pengembalian dana memerlukan minimal peran **Customer Service Returns** (`point_of_sale.group_returns`) atau **Retail Manager** (`point_of_sale.group_manager`).
* **Struk Luring Tertahan di Tinjauan**: Buka **Point of Sale → Operations → Late Receipts** menggunakan akun **Retail Manager**, lalu terima struk tersebut ke dalam shift yang sedang terbuka pada kasir bersangkutan.
