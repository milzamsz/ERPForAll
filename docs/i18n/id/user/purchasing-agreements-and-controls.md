---
schema: 1
id: user/purchasing-agreements-and-controls
title: "Perjanjian Pembelian, RFQ Alternatif, Daftar Harga, dan Analitik"
description: "Mengatur Pengaturan Pembelian, mengelola Daftar Harga Pemasok, menyusun Perjanjian Pembelian (Blanket Order), membandingkan RFQ Alternatif, serta menganalisis belanja lewat Laporan Pembelian."
audience: "functional"
kind: "task"
module: "purchase"
version: "next"
lang: "id"
source_hash: "f4aa933117268353a437e912d7165d3cd8d828aecba7bf05477f635bef92f519"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Perjanjian Pembelian, RFQ Alternatif, Daftar Harga, dan Analitik

Selain pesanan pembelian satuan, ERPForAll membantu tim pengadaan menstandardisasi harga pemasok, menjalankan tender kompetitif dengan RFQ Alternatif, menyepakati Blanket Order jangka panjang, menerapkan kontrol persetujuan dan pencocokan 3 arah, serta memantau belanja lewat Laporan Pembelian dinamis.

<a id="purchase-settings"></a>
## Mengatur Kontrol dan Pengaturan Pembelian

Buka **Purchase → Configuration → Settings** (membutuhkan peran Purchase Administrator / Settings Administration) untuk mengatur kebijakan pengadaan perusahaan:

* **Order Approval**: Mewajibkan persetujuan kedua manajer (**Approve Order**) setiap kali nilai PO melampaui ambang batas tertentu (misalnya `$5,000`).
* **Lock Confirmed Orders**: Mengunci PO terkonfirmasi otomatis agar tidak dapat diubah lagi, atau membiarkannya tetap dapat disunting sesuai kebutuhan operasional.
* **Three-Way Bill Matching** membandingkan kuantitas **Dipesan (Ordered)**, **Diterima (Received)**, dan **Ditagih (Billed)** pada tagihan pemasok. Untuk jasa tanpa catatan penerimaan, sistem memakai kuantitas pesanan. Gunakan [alur tinjauan selisih](approvals-workflows-and-inbox.md#vendor-bill-match) jika perlu persetujuan sebelum posting. Jika ada selisih, klik **Block Payment** pada tagihan sampai pemeriksaan selesai. Status pencocokan saja tidak menahan pembayaran. Lihat [Menahan pembayaran](record-and-settle-invoices.md#block-payment).
* **Days to Purchase**: Cadangan waktu tunggu yang dipakai aturan pengisian ulang otomatis agar RFQ diterbitkan sebelum stok habis.

![Pengaturan Pembelian menyatukan batas persetujuan, penguncian pesanan, pencocokan tagihan 3 arah, dan waktu tunggu pengadaan.](../../../assets/user-manual/purchasing/purchase-settings.webp)

<a id="vendor-pricelists"></a>
## Mengelola Daftar Harga Pemasok (Vendor Pricelists)

1. Buka **Purchase → Products → Vendor Pricelists** untuk melihat seluruh harga kesepakatan pemasok lintas produk.
2. Klik **New** untuk menambahkan aturan harga pemasok:
   * **Vendor** dan **Product** (beserta nama/kode produk milik pemasok bila perlu).
   * **Minimum Quantity**: Ambang kuantitas bertingkat (misalnya harga satuan `1` unit vs harga grosir `50` unit).
   * **Unit Price**, **Currency**, **Delivery Lead Time (hari)**, dan masa berlaku (**Validity**) opsional.
3. Setiap kali pembeli memilih produk pada RFQ baru—atau saat Replenishment gudang membuat RFQ otomatis—ERPForAll memilih pemasok dan harga satuan paling sesuai secara otomatis.

![Daftar Harga Pemasok menyimpan tingkatan volume, mata uang, harga kesepakatan, dan waktu kirim pemasok.](../../../assets/user-manual/purchasing/vendor-pricelists.webp)

<a id="purchase-agreements"></a>
## Menyusun Perjanjian Pembelian (Blanket Order)

Gunakan **Purchase Agreements** untuk mengunci harga kontrak dan target kuantitas bersama pemasok selama periode tertentu:

1. Buka **Purchase → Orders → Purchase Agreements** lalu klik **New**.
2. Pilih **Agreement Type**. Untuk *Blanket Order*, tentukan **Vendor** sebelum konfirmasi. Untuk *Call for Tenders*, Anda bisa mengganti pemasok setiap kali membuat RFQ. Pilih mata uang kontrak (awalnya mata uang perusahaan), masukkan tanggal dan cantumkan setiap produk sekali beserta kuantitas dan harga satuannya.
3. Klik **Save** lalu **Confirm** (mendapat nomor urut seperti `PA00001`).
4. Selama masa kontrak, klik **New Quotation**. Untuk *Blanket Order*, RFQ hanya memuat sisa kuantitas setelah dikurangi penawaran dan pesanan aktif. Kurangi lagi sesuai kebutuhan pengiriman kali ini. Untuk *Call for Tenders*, setiap pemasok menerima kuantitas yang sama.
5. Anda juga bisa memilih **Purchase Agreement** yang sudah dikonfirmasi pada RFQ. Pemasok harus sesuai dengan *Blanket Order*. Sistem mengonversi harga kontrak ke satuan baris dan mata uang RFQ tanpa menambahkan diskon daftar harga pemasok. Produk tanpa harga kontrak positif mengikuti perhitungan harga biasa.
6. Konfirmasi atau batalkan semua penawaran terbuka sebelum menutup atau membatalkan perjanjian. RFQ yang dibuat dalam masa kontrak tetap bisa dikonfirmasi setelah tenggat.

Jika perjanjian lama memuat dua baris produk yang sama, gabungkan keduanya sebelum membuat RFQ lagi. Proses peningkatan versi mempertahankan baris asli.

![Perjanjian Pembelian (Blanket Order) terkonfirmasi melacak produk kontrak pemasok, target kuantitas, dan harga satuan yang disepakati.](../../../assets/user-manual/purchasing/purchase-agreement.webp)

<a id="alternative-rfqs"></a>
## Membandingkan RFQ Alternatif Berdampingan

Untuk meminta penawaran kompetitif dari beberapa pemasok atas kebutuhan yang sama:

1. Buka draf RFQ (misalnya `PO00023`) lalu klik **Alternative** (atau **Create Alternative**).
2. Pilih **Alternative Vendor** lalu klik **Create Alternative**. Jika **Copy Products** aktif, RFQ baru merujuk ke permintaan pembelian yang sama dan mempertahankan alokasi biaya serta aset. *Blanket Order* untuk pemasok berbeda tetap terhubung hanya ke RFQ semula.
3. Isi penawaran harga dan waktu kirim dari masing-masing pemasok pada RFQ terkait.
4. Klik **Alternatives** untuk membandingkan status, harga satuan, kuantitas, mata uang dan jadwal tiba. Buka baris pilihan, lalu klik **Open Order** pada formulirnya untuk memeriksa dan mengonfirmasi RFQ pemenang.
5. Setelah pesanan terkonfirmasi, klik **Cancel Alternatives** untuk membatalkan RFQ lain yang masih berupa draf atau sudah dikirim dalam kelompok itu. RFQ yang menunggu persetujuan dan pesanan terkonfirmasi tetap pada statusnya. RFQ yang dibatalkan tidak lagi tampil dalam perbandingan.

![Perbandingan RFQ Alternatif menampilkan penawaran beberapa pemasok secara berdampingan agar pembeli dapat memilih penawaran terbaik.](../../../assets/user-manual/purchasing/compare-alternatives.webp)

<a id="purchase-analytics"></a>
## Menganalisis Belanja dengan Laporan Pembelian

Buka **Purchase → Reporting** untuk memantau kinerja pengadaan melalui tiga tampilan:

* **Purchase Report** merangkum total belanja per pemasok dan pesanan, dengan filter periode, rincian dan ekspor PDF/XLSX. Sistem mengonversi nilai pesanan valuta asing dengan kurs tersimpan dan membulatkan nilai setiap pesanan dalam mata uang perusahaan agar rincian, subtotal pemasok, dan total keseluruhan sesuai.
* **Purchases by Product** membandingkan total **Ordered**, **Received**, **Billed**, dan **Untaxed** per produk antarperiode untuk memantau sisa penerimaan dan penagihan. Pembulatan nilai pesanan valuta asing dilakukan per baris di sini dan per pesanan di **Purchase Report**, sehingga total keduanya dapat berselisih beberapa sen.
* **Purchase Pivot & Graph** menyajikan analisis interaktif melalui **List**, **Pivot**, dan **Graph** per pemasok, produk, pesanan, atau perusahaan. Pilih satu perusahaan bila perusahaan Anda menggunakan mata uang berbeda.

Ketiga laporan hanya menghitung pesanan pembelian yang sudah dikonfirmasi. Sistem mengecualikan RFQ, pesanan yang masih menunggu persetujuan manajer dan pesanan yang sudah dibatalkan. Nilai memakai mata uang perusahaan, sedangkan kuantitas memakai satuan produk. Misalnya, satu karton berisi 24 buah dihitung sebagai 24 buah. Hanya tampilan **List** yang menyajikan keduanya seperti yang tercantum pada pesanan.

![Purchase Report merangkum total belanja pengadaan berdasarkan pemasok dan pesanan lengkap dengan filter serta ekspor.](../../../assets/user-manual/purchasing/purchase-report.webp)

<a id="troubleshooting"></a>
## Mengatasi Kendala Perjanjian & RFQ Alternatif

* **Cakupan Pemasok Alternatif**: Pemilih **Alternative Vendor** otomatis dibatasi pada kontak milik perusahaan aktif (atau kontak bersama lintas perusahaan) untuk mencegah kesalahan posting antarperusahaan.
* **Menyaring Direktori Pemasok**: Menu **Purchase → Orders → Vendors** otomatis mengaktifkan chip filter **Vendors** (menampilkan kontak yang memiliki pesanan pembelian atau daftar harga pemasok). Klik `×` pada chip tersebut jika Anda ingin melihat seluruh kontak.
