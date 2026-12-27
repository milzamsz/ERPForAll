---
schema: 1
id: user/inventory-traceability-and-routes
title: "Lot, Nomor Seri, Tanggal Kedaluwarsa, Rute Multi-Tahap, dan Landed Cost"
description: "Mengaktifkan pengaturan gudang lanjutan, melacak lot, nomor seri unik, dan kedaluwarsa, mengatur lokasi penyimpanan, putaway, rute, serta mengalokasikan Landed Cost ke valuasi stok."
audience: "functional"
kind: "task"
module: "stock"
version: "next"
lang: "id"
source_hash: "994a91f63b754de4de42ce1b7b89da470d78da5a9983b0d947a27ea0b89bf4c4"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Lot, Nomor Seri, Tanggal Kedaluwarsa, Rute Multi-Tahap, dan Landed Cost

Operasi gudang tingkat lanjut membutuhkan pelacakan batch dan nomor seri, pemantauan masa kedaluwarsa, aturan putaway multi-lokasi, serta kapitalisasi biaya tambahan (landed cost) seperti ongkos kirim dan bea masuk ke dalam nilai persediaan.

<a id="enable-inventory-features"></a>
## Mengaktifkan Pelacakan, Lokasi, Paket, dan Rute

1. Buka **Inventory → More → Configuration → Settings** (membutuhkan izin Inventory Administrator / Settings Administration).
2. Aktifkan kapabilitas gudang yang dibutuhkan:
   * **Company-wide lot tracking** (Traceability): Membuka **Products → Lots/Serial Numbers** serta pengisian lot/seri pada transfer.
   * **Packages**: Membuka **Products → Packages** dan **Configuration → Package Types** untuk pengelolaan palet dan karton.
   * **Multiple locations**: Membuka **Configuration → Locations**, **Storage Categories**, dan **Putaway Rules**.
   * Aktifkan **Advanced routes** untuk membuka **Configuration → Routes** dan **Rules** bagi penerimaan dan pengiriman bertahap.
3. Klik **Save** lalu muat ulang halaman agar menu konfigurasi baru tampil di bawah **Inventory → Products** dan **Inventory → More → Configuration**.

![Pengaturan Inventaris mengaktifkan Pelacakan Lot & Seri, Paket, Multi-Lokasi, Rute Lanjutan, dan kontrol Valuasi.](../../../assets/user-manual/inventory/inventory-settings.webp)

<a id="lots-serials-expiry"></a>
## Melacak Lot, Nomor Seri, dan Tanggal Kedaluwarsa

1. **Aktifkan Pelacakan pada Produk**: Buka produk storable → tab **Inventory** → atur **Traceability** ke **By Lots** (berdasarkan batch) atau **By Unique Serial Number** (satu unit per seri). Untuk barang kedaluwarsa, aktifkan **Expiration Date** dan isi masa simpan (misalnya `365` hari).
2. **Penerimaan dengan Lot & Kedaluwarsa**:
   * Buka dokumen penerimaan (**Inventory → Operations → Receipts**) lalu pindah ke tab **Detailed Operations**.
   * Isi atau pilih **Lot/Serial Number** (misalnya `LOT-UM-QA-01`), periksa **Expiration Date** yang dihitung otomatis atau ganti dengan tanggal pada barang. Isi **Quantity** yang diterima lalu klik **Validate**.
3. Buka **Inventory → Products → Lots/Serial Numbers** untuk memeriksa lot atau nomor seri aktif, lokasi, stok, tanggal kedaluwarsa dan tanggal peringatan. Pengiriman keluar mencadangkan stok terlacak secara otomatis dengan FIFO atau strategi pengeluaran lainnya. Sistem melewati lot kedaluwarsa dan menolak pengiriman yang memuatnya. Transfer internal, scrap dan retur ke pemasok tetap dapat memindahkannya. Koreksi **Expiration Date** ikut mengubah tanggal terbaik sebelum digunakan, pengeluaran dan peringatan.

![Daftar Lots/Serial Numbers menampilkan setiap batch terlacak beserta produk, stok on-hand, dan tanggal kedaluwarsanya.](../../../assets/user-manual/inventory/lots-serials.webp)

![Tab Detailed Operations pada penerimaan yang divalidasi mencatat nomor Lot/Seri dan Tanggal Kedaluwarsa setiap baris barang.](../../../assets/user-manual/inventory/receipt-lot-expiry.webp)

<a id="locations-routes-putaway"></a>
## Lokasi, Kategori Penyimpanan, Aturan Putaway, dan Rute

Di bawah **Inventory → More → Configuration**:

* **Locations**: Definisikan zona fisik (seperti Area Penerimaan, Gudang Dingin, Lorong A, Area Packing) sebagai sub-lokasi di bawah lokasi stok gudang utama.
* Di **Storage Categories & Putaway Rules**, batasi berat maksimum atau kapasitas kemasan tiap kategori penyimpanan dan arahkan barang datang ke rak yang sesuai. Jika tidak ada satu rak yang dapat menampung semua barang, sistem tetap membuat rencana. Bagi barisnya ke beberapa rak di **Detailed Operations** sebelum validasi.
* Di **Routes & Rules**, atur aturan tarik dan dorong antarlokasi seperti *Buy*, *Replenish on Order (MTO)*, *Input → Quality → Stock* atau *Pick → Pack → Ship*. Aturan dorong membuat transfer berikutnya ketika barang tiba di lokasi sumber. Rute dapat berlaku untuk produk, kategori produk beserta subkategori, jenis kemasan atau gudang. Rute tanpa penetapan berlaku untuk semua barang. Jika beberapa rute cocok, sistem mengutamakan yang paling spesifik dalam urutan tersebut. **Lead Time** menentukan berapa hari lagi transfer berikutnya jatuh tempo.
  * Pesanan penjualan mengambil stok dari gudangnya. Tetapkan rute *Buy* atau rute dorong pada barang dagangan. Jika produk memiliki rute tarik seperti *Replenish on Order (MTO)*, konfirmasi pesanan ditolak dan pesan menampilkan produk serta rutenya.

![Routes mendefinisikan bagaimana produk bergerak antara pemasok, zona gudang, dan pelanggan.](../../../assets/user-manual/inventory/routes-config.webp)

<a id="landed-costs"></a>
## Mengalokasikan Landed Cost ke Valuasi Persediaan

Ketika ongkos kirim masuk, asuransi, atau bea masuk harus dikapitalisasi ke harga pokok persediaan alih-alih langsung dibebankan:

1. Pastikan dokumen penerimaan stok telah berstatus **Done** dan Anda memiliki produk jasa yang ditandai sebagai layanan Landed Cost (misalnya *Inbound Freight & Customs*).
2. Buka **Inventory → Operations → Landed Costs** lalu klik **New**.
3. Lengkapi header (**Date**, **Account Journal**, dan **Transfers** memilih satu atau beberapa penerimaan tervalidasi).
4. Pada tab **Additional Costs**, tambahkan baris biaya berisi **Product**, **Description**, **Account**, **Split Method** (*Equal*, *By Quantity*, *By Current Cost*, *By Weight*, atau *By Volume*), dan nominal **Cost** (misalnya `$100.00`).
5. Klik **Compute** lalu buka tab **Valuation Adjustments** untuk memeriksa **Former Cost**, **Additional Landed Cost**, dan **New Cost** tiap produk (misalnya `$500.00 + $100.00 = $600.00`).
6. Klik **Validate**. Landed Cost berubah menjadi **Posted** dan memperbarui valuasi persediaan.

Jika Inventory Accounting aktif, biaya hanya dibagi di antara produk dengan pelacakan persediaan. **Validate** membuat satu permintaan biaya per baris penerimaan. Manajer akuntansi selain Anda harus menyetujui setiap permintaan. Status Landed Cost menjadi **Posted** setelah persetujuan terakhir. Jika ada yang ditolak, klik **Withdraw Cost Requests**. Selama belum ada permintaan yang diposting, Landed Cost kembali ke draf sehingga Anda bisa mengoreksinya. Jika sebagian sudah diposting, nilainya tetap. Klik **Submit Cost Requests** untuk meminta kembali persetujuan yang tersisa.

![Landed Cost berstatus Posted menampilkan rincian Former Cost, Additional Landed Cost, dan New Cost pada tab Valuation Adjustments.](../../../assets/user-manual/inventory/landed-cost-valuation.webp)

<a id="inventory-tax"></a>
## Memasukkan pajak pembelian ke biaya persediaan

Jika Anda menggunakan pencatatan persediaan perpetual, buka **Accounting → Configuration → Taxes** sebelum membuat pesanan. Untuk pajak pembelian yang seluruhnya tidak dapat dikreditkan, centang **Include in Inventory Cost** pada tab **Definition**. Pada distribusi tagihan dan nota kredit, kosongkan akun pajak atau pilih akun beban. Baris pajak harus dikecualikan dari penutupan pajak. Biarkan opsi ini nonaktif untuk pajak yang dapat dikreditkan.

Misalnya, delapan unit seharga Rp100.000 per unit ditambah pajak 11% masuk ke persediaan senilai Rp888.000. Tagihan pemasok menutup saldo penerimaan sebesar itu. Setelah empat unit dikembalikan dan nota kredit dicatat dengan harga yang sama, nilai persediaan tersisa Rp444.000. Jika harga pada tagihan berbeda, **Review price difference** ikut memperhitungkan pajaknya. Pajak atas jasa pada tagihan yang sama tetap dicatat sebagai beban.

Jika pembelian tadi juga dikenai pajak yang dapat dikreditkan sebesar 5% dari harga bersih Rp800.000, gunakan definisi pajak tersendiri dan biarkan **Include in Inventory Cost** nonaktif untuk pajak itu. Total tagihan menjadi Rp928.000. Persediaan tetap bernilai Rp888.000 dan Rp40.000 masuk ke akun pajak masukan. Jika kedua pajak dicatat terpisah pada tagihan lama, alokasikan hanya beban pajak Rp88.000 yang tidak dapat dikreditkan sebagai Landed Cost, itu pun jika nilai penerimaan belum mencakupnya.

**Jangan mencatat pajak yang sama lagi sebagai Landed Cost.** Secara bawaan opsi ini nonaktif. Pesanan dan saldo yang sudah ada tetap mengikuti perlakuan semula. Untuk mengubah pengaturan pajak yang sudah digunakan, duplikasikan pajak tersebut untuk pesanan berikutnya. Jika tagihan lama mencatat pajak sebagai beban dan Anda ingin memasukkannya ke biaya persediaan, buat Landed Cost untuk penerimaan tersebut dengan akun beban yang sama.

<a id="troubleshooting"></a>
## Mengatasi Kendala Pelacakan, Rute, dan Valuasi

* **Kolom Lot/Seri Tidak Muncul di Transfer**: Pastikan **Company-wide lot tracking** aktif pada **Inventory Settings** dan **Traceability** pada produk sudah diatur ke *By Lots* atau *By Unique Serial Number*.
* **Tab Valuation Adjustments Kosong pada Landed Cost**: Pastikan Transfer yang dipilih sudah berstatus **Done** dan memuat produk storable sebelum mengklik **Compute**.
* **Laporan Stock Valuation Membutuhkan Cost State Terpublikasi**: Jika **Reporting → Stock Valuation** melaporkan baris tanpa valuasi terpublikasi, pastikan biaya standar/rata-rata produk telah dipublikasikan sebelum membuka ulang laporan.
