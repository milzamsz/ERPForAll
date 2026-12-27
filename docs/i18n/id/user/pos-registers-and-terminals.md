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
source_hash: "4df4380917678787141d8c7ffad3033bcd3feab9545af547a36a6189b97043d7"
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

<a id="cash-rounding"></a>
## Mengatur pembulatan tunai per mesin kasir

Secara bawaan, pembulatan tunai tidak aktif. Perbarui aplikasi terminal sebelum mengaktifkannya.

1. Minta administrator sistem membuka **Accounting → More → Configuration → Settings → Configure company accounting** untuk perusahaan pemilik mesin kasir, mengaktifkan **Configure Cash Rounding Rules**, lalu menyimpan perubahan.
2. Sebagai **Accounting Administrator**, buat aturan di **Accounting → Configuration → Cash Roundings**. Isi **Rounding Precision** dengan kelipatan positif dari satuan terkecil mata uang. Pilih **Add a rounding line** pada **Rounding Strategy**. POS tidak mendukung **Modify tax amount**. Pilih **Rounding Method** serta akun aktif perusahaan untuk **Profit Account** (pendapatan) dan **Loss Account** (beban).
3. Tutup sif. Sebagai **Retail Manager** dengan hak baca akuntansi, buka **Point of Sale → Configuration → Registers**, pilih aturan di **Cash rounding**, lalu simpan. Kosongkan kolom ini untuk menonaktifkan pembulatan pada mesin kasir tersebut.

Dengan presisi **100** dan metode **Half towards nearest**, pelanggan membayar tunai Rp12.400 untuk transaksi Rp12.350. Jika pelanggan menyerahkan Rp13.000, kembaliannya Rp600. Struk menunjukkan selisih pembulatan Rp50 yang masuk ke akun pendapatan saat sif ditutup. Nilai penjualan, pajak dan faktur tetap sesuai transaksi awal.

Pembulatan hanya berlaku bila seluruh pembayaran tunai. Setiap nominal tunai yang dimasukkan harus sesuai kelipatan pembulatan. Jika hasil pembulatan nol, gabungkan barang atau pilih metode pembayaran lain. Pembayaran dengan kartu, kupon atau kombinasi tunai dan nontunai tetap mengikuti total awal. Restoran membulatkan sekali pada struk akhir. Penjualan luring mengikuti aturan dari katalog yang diunduh.

Kembalikan dana secara tunai untuk struk yang dibulatkan. Untuk retur sebagian, sistem membulatkan nilai gabungan semua retur sesuai aturan pada struk asal, lalu mengurangi hasilnya dengan dana yang sudah dikembalikan. Pada retur terakhir bisa jadi tidak ada lagi uang yang perlu dibayarkan.

<a id="terminal-sales-and-payments"></a>
## Melayani Transaksi di Terminal Web Kasir

1. Buka **Point of Sale → Terminal** (atau buka langsung dari kartu kasir pada dasbor) dan pastikan nama kasir serta shift aktif pada bilah atas sudah benar.
2. Gunakan tab mode di bagian atas untuk beralih antara **Sell**, **Returns**, **Cash & Close**, **Sync Queue**, **Devices**, **Restaurant** (apabila `pos_restaurant` terpasang), dan **Fullscreen**:
   * **Menambahkan Barang**: Pindai kode batang atau cari nama/kode produk pada bilah pencarian, atau klik ubin produk langsung. Beralih antara mode pencarian **Product**, **Card**, dan **Voucher** di sebelah kolom pencarian.
   * **Menautkan Pelanggan, Anggota, atau Kode Promo**: Pada panel keranjang di sisi kanan, pilih **Customer** atau **Member**, lalu masukkan **Promo code** bila ada agar potongan kampanye terhitung sebelum pembayaran.
   * Klik **Hold Draft** untuk menahan keranjang sementara Anda melayani pelanggan berikutnya, atau **Clear Cart** untuk mengosongkan keranjang yang belum dibayar. **Resume** membuka kembali keranjang tertahan dan menahan keranjang di layar. Selesaikan pembayaran atau hapus rincian pembayarannya sebelum mengganti keranjang.
   * Isi kuantitas dengan jumlah desimal maksimal sesuai **Product Unit** di **Settings → Technical → Decimal Accuracy** (bawaan dua desimal).
3. Klik **Pay**, pilih satu atau beberapa metode pembayaran, periksa uang yang diterima dan kembalian, lalu selesaikan transaksi. ERPForAll mencatat struk, memperbarui stok dan antrean akuntansi, lalu mencetak atau menampilkan ringkasan struk. Barang diambil dari lokasi stok kasir dahulu, kemudian dari rak di bawahnya. Barang di rak tujuan aturan penyimpanan dapat langsung dijual tanpa transfer tambahan.

![Terminal web Point of Sale memadukan pencarian kode batang dan katalog produk dengan kontrol keranjang, pencarian anggota, kode promo, dan pembayaran satu klik.](../../../assets/user-manual/pos/pos-terminal.webp)

<a id="shifts-cash-and-returns"></a>
## Mengelola Shift, Mutasi Kas, Retur, dan Penutupan Shift

1. Buka **Point of Sale → Operations → Shifts** untuk meninjau sif terjadwal, terbuka dan selesai beserta kasir, waktu mulai, **Sales**, **Refunds** dan **Cash Difference**. Retail Manager bisa membatalkan jadwal yang keliru lewat **Cancel shift**. Sif yang telanjur dibuka harus ditutup. Saat membuka sif, kasir memasukkan hasil hitung uang tunai di laci. Bila berbeda dari hitungan terakhir di **Expected in drawer**, sistem meminta alasan dan menampilkannya pada sif. Selisih ini tidak diposting otomatis. Jika uang disetor ke bank tanpa pencatatan pergerakan kas, catat bersama tim akuntansi.
2. **Cash Movements** (**Point of Sale → Operations → Cash Movements** atau tab **Cash & Close** di terminal): Catat setoran modal awal (kas masuk) dan penarikan kas (kas keluar/setor brankas) disertai keterangan agar saldo kas yang diharapkan selalu dapat diaudit.
3. Buka **Point of Sale → Operations → Receipts** atau **Payments** untuk memeriksa struk selesai, rincian produk, promosi serta pembagian metode pembayaran. Jika pelanggan meminta faktur setelah membayar, buka struk lalu klik **Create invoice**. Ini berlaku selama sif struk itu masih terbuka dan belum ada retur. Setelah itu, lakukan retur lalu jual kembali dengan faktur.
4. Untuk retur, gunakan hak **Customer Service Returns** atau **Retail Manager**. Cari struk asal di tab **Returns**, pilih kuantitas yang dikembalikan dan selesaikan pengembalian dana. Jika koneksi terputus sebelum ada jawaban, klik **Send Refund Again** saat diminta. Sistem hanya mencatatnya sekali.
5. Di **Cash & Close**, isi hasil hitung kas penutupan untuk menghitung **Cash Difference** terhadap saldo yang diharapkan dan memposting jurnal penutupan. Retail Manager bisa melihat saldo dan selisih sebelum penutupan. Kasir menghitung tanpa melihat keduanya. Bila selisih melebihi toleransi, hitung ulang atau minta manajer mengisi alasan lalu menutup sif. Sif yang melewati tengah malam menghasilkan satu jurnal per hari kerja agar penjualan dan pajak tetap di bulan transaksi. Saldo laci yang diharapkan sudah memperhitungkan pembulatan tunai. **Cash Tolerance** menentukan batas selisih antara hasil hitung dan saldo tersebut sebelum penutupan memerlukan persetujuan manajer. Terminal mengirim dahulu struk yang tertunda di perangkat dan menunggu semuanya diterima sebelum menutup sif.

![Shift Overview melacak setiap shift kasir dalam status Scheduled, Open, dan Closed lengkap dengan total penjualan, retur, dan selisih kas.](../../../assets/user-manual/pos/pos-shifts.webp)

<a id="offline-replay-and-branch-integration"></a>
## Struk Luring Terlambat, Pengiriman Ulang Tunai, dan Integrasi Cabang

* **Pengiriman Ulang Tunai Luring & Late Receipts**: Apabila layanan cabang mengirimkan struk tunai luring setelah shift asalnya terlanjur ditutup, ERPForAll menampung struk tersebut di **Point of Sale → Operations → Late Receipts** agar ditinjau Manajer Ritel tanpa mengubah shift yang sudah ditutup secara diam-diam. Menyetujui struk terlambat akan menyelesaikannya secara rapi ke dalam shift aktif yang terbuka. Sif terbuka yang menerima struk menghitung dan menampilkannya di **Receipts**. Sampai diterima, sif penjualan menampilkannya di **Late receipts**.
* Saat koneksi terputus, terminal menampilkan **Offline** dan hanya menerima tunai. Terminal mencoba terhubung kembali setidaknya setiap menit lalu mengirim struk di **Sync Queue**. Klik **Check Status** untuk langsung mencoba.
* Jika sistem menolak struk yang sudah dibayar pelanggan, **Sync Queue** menampilkan produk, pembayaran dan alasannya. Klik **Reopen as Cart**, koreksi keranjang, cocokkan pembayaran dengan uang yang diterima lalu catat lagi. Retail Manager juga dapat mencatat alasan untuk tidak membukukannya lalu mengklik **Close with Reason**. Sif baru dapat ditutup setelah salah satu langkah itu selesai. Daftar dan alasannya tersimpan di perangkat. Hapus penyimpanan peramban hanya jika semua masalah sudah selesai.
* **Jurnal Kejadian Kasir**: Setiap mesin kasir menerbitkan urutan kejadian bisnis yang sudah berkomit (`shift.opened`, `shift.closed`, `cash.moved`, `receipt.review_required`, `receipt.paid`, `receipt.refunded`) bagi akun **Register Event Reader** yang berwenang.
* **Kredensial Kasir Terbatas**: Administrator sistem dengan peran **Retail Manager** dapat menerbitkan kunci API khusus berbatas waktu dan terikat pada satu shift untuk perangkat perantara cabang, sehingga perangkat konter tidak pernah menggunakan kredensial administrator.

<a id="reporting-and-configuration"></a>
## Pelaporan Point of Sale

Manajer Ritel dapat memantau kinerja gerai melalui **Point of Sale → Reporting**:

* **Retail Sales**: Menganalisis penjualan bersih, volume, dan nilai rata-rata keranjang per kasir, shift, dan produk.
* **Supplier Sell-out**: Melacak penjualan produk dikelompokkan berdasarkan pemasok untuk kebutuhan pengisian ulang stok dan evaluasi rabat.
* **Tender Analysis**: Membandingkan komposisi pembayaran antar tunai, kartu, kupon, dan metode digital. Nilai yang dijumlahkan adalah **Amount kept**, yaitu **Amount** yang diserahkan pelanggan dikurangi kembalian.
* **Cash Variances**: Mengaudit kelebihan maupun kekurangan kas per shift lintas kasir dan gerai. **Opening difference** menunjukkan kas yang berkurang atau bertambah di antara dua sif.
* **Returns and Refunds**: Meninjau jumlah, nilai, dan alasan retur pelanggan.
* **Promotion Usage**: Mengukur dampak potongan harga dan jumlah penukaran kampanye (lihat [Promosi, Kartu Anggota, Hadiah, dan Kupon](pos-promotions-and-membership.md)).

<a id="troubleshooting"></a>
## Mengatasi Kendala Point of Sale

* **Terminal Tidak Dapat Menyelesaikan Penjualan**: Pastikan kasir memiliki shift berstatus **Open** atas nama pengguna aktif pada perusahaan yang dipilih, serta indikator **Online** berwarna hijau (atau periksa **Sync Queue** saat koneksi baru pulih).
* **Tab Returns Tidak Tersedia**: Pemrosesan pengembalian dana memerlukan minimal peran **Customer Service Returns** (`point_of_sale.group_returns`) atau **Retail Manager** (`point_of_sale.group_manager`).
* **Struk Luring Tertahan di Tinjauan**: Buka **Point of Sale → Operations → Late Receipts** menggunakan akun **Retail Manager**, lalu terima struk tersebut ke dalam shift yang sedang terbuka pada kasir bersangkutan.
