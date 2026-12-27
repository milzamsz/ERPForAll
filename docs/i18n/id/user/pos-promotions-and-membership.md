---
schema: 1
id: user/pos-promotions-and-membership
title: "Promosi, Kartu Anggota, Hadiah, dan Kupon"
description: "Menyusun kampanye dan penawaran promosi berversi, menguji perhitungan keranjang lewat Simulate a Basket, mengelola kartu anggota, buku besar poin, katalog hadiah, kupon, serta rekonsiliasi penyelesaian jaringan."
audience: "functional"
kind: "task"
module: "promotion"
version: "next"
lang: "id"
source_hash: "063e81515b0fd3374d1e56eea4be21cb2f1d6f2a102a5f4197563cc567c11d07"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Promosi, Kartu Anggota, Hadiah, dan Kupon

Modul **Promotion Manager** (`promotion`) dan **Membership** (`membership`) terintegrasi langsung dengan **Point of Sale** sehingga tim ritel dapat menjalankan kampanye diskon yang terkendali dan berversi bersama program loyalitas pelanggan, penukaran poin, kupon, serta penyelesaian antar-gerai.

<a id="before-starting"></a>
## Prasyarat dan Peran

* **Peran Promosi**:
  * **Promotion User (`promotion.group_promotion_user`)**: Mengevaluasi promosi aktif saat pembayaran di kasir (otomatis diwarisi oleh peran **Cashier**).
  * **Promotion Manager (`promotion.group_promotion_manager`)**: Membuat dan mengaktifkan **Campaigns**, **Offers**, dan **Product Tags**, menjalankan **Simulate a Basket**, serta meninjau laporan **Redemptions** dan **Promotion Usage** (diwarisi oleh **Retail Manager**).
* **Peran Keanggotaan**:
  * **Membership Operator (`membership.group_member_operator`)**: Mencari **Member Cards**, **Vouchers**, **Point Ledger**, dan **Rewards Redeemed** (diwarisi oleh **Cashier**).
  * **Member Services Desk (`membership.group_member_service`)**: Memproses penukaran poin pelanggan melalui **Membership → Redeem Points**.
  * **Membership Manager (`membership.group_member_manager`)**: Mengatur **Programs**, **Member Types**, **Reward Catalog**, **Program Accounting**, dan meninjau **Network Settlements** (diwarisi oleh **Retail Manager**).

<a id="promotion-campaigns-and-offers"></a>
## Mengatur Kampanye Promosi, Penawaran, dan Tag Produk

Buka **Point of Sale → More → Promotions** dengan peran **Promotion Manager** (atau **Retail Manager**):

1. **Product Tags** (**Promotions → Product Tags**): Kelompokkan produk sasaran menggunakan tag promosi agar penawaran dapat memilih rangkaian produk tertentu tanpa mengubah kategori utama produk.
2. **Campaigns** (**Promotions → Campaigns**): Buat kampanye dengan menentukan **Company**, opsional **Store codes** (misalnya `JKT-01` atau `NN-DEMO-01`), tanggal berlaku **Starts on** dan **Ends on**, serta status **Enabled**.
3. **Offers** (**Promotions → Offers**): Tentukan aturan harga berversi di dalam kampanye—seperti diskon persentase, potongan nominal tetap, paket beli-lebih-hemat, pemicu kode promo, serta **Quotas** batas penukaran—agar evaluasi diskon di kasir selalu konsisten.

![Daftar Campaigns menentukan cakupan perusahaan, kode gerai, rentang masa berlaku, serta status aktif bagi aturan promosi ritel.](../../../assets/user-manual/pos/pos-promotions-campaigns.webp)

<a id="basket-simulation-and-usage"></a>
## Simulasi Keranjang dan Audit Penggunaan Promosi

1. Buka **Point of Sale → More → Promotions → Simulate a Basket** sebelum kampanye dijalankan untuk menguji contoh jumlah produk, kode gerai, kelayakan anggota, dan kode promo tanpa membuat transaksi nyata.
2. Periksa penawaran mana saja yang aktif, urutan penerapan atau penggabungan potongan, serta total bersih keranjang yang dihasilkan.
3. Setelah kampanye berjalan, lacak setiap potongan yang digunakan pada **Promotions → Redemptions** dan evaluasi efektivitas kampanye melalui **Point of Sale → Reporting → Promotion Usage**.

<a id="member-cards-points-and-vouchers"></a>
## Mengelola Kartu Anggota, Poin, dan Kupon

Operasional keanggotaan dapat dibuka melalui aplikasi **Membership** maupun melalui **Point of Sale → More → Membership**:

1. Di **Membership → Member Cards**, terbitkan dan cari kartu dengan **Card Number**, **Contact**, **Contact Phone**, **Membership Type**, **Program**, **Point Balance** dan status **Active**. Jika kartu hilang, **Member Services Desk** mengganti nomor lama dengan nomor baru. Poin, riwayat dan voucher tetap tersimpan. Nomor lama berhenti berlaku. **Contact** dan **Program** hanya dapat diubah sebelum ada transaksi. Struk tetap dapat diretur setelah kartu atau program diarsipkan dan poinnya dikurangi dari kartu.
2. **Point Ledger** (**Membership → Member Ledger** atau **Point of Sale → Membership → Point Ledger**): Audit setiap perolehan poin, penyesuaian, kedaluwarsa, dan penukaran pada akun anggota.
3. Tim layanan pelanggan membuka **Membership → Redeem Points** untuk menukar poin dengan barang atau diskon di **Membership → Reward Catalog** (juga tersedia di **Point of Sale → Configuration → Membership Rewards**). Buka transaksi di **Membership → Redemptions** untuk menyiapkan pengiriman hadiah atau membuatnya kembali jika gudang membatalkannya. **Cancel redemption** mengembalikan poin dan jumlah hadiah sekali saja. Pembatalan berlaku sebelum poin kedaluwarsa pada akhir tahun, selama voucher belum digunakan dan hadiah tidak memiliki pengiriman terbuka atau selesai. Kupon undian tidak dapat dibatalkan.
4. Di **Membership → Vouchers**, pantau voucher, masa berlaku dan status penukarannya. Kasir dapat memindai atau memasukkan **Card** atau **Voucher** pada layar pembayaran POS. Dengan peran layanan anggota, kasir juga bisa menukar poin langsung di sana. Tautkan kartu anggota, isi jumlah poin di **Redeem Points** lalu klik **Redeem Voucher**. Terminal menampilkan kode, nilai dan batas penggunaan voucher yang siap dicetak untuk pelanggan.

![Daftar Member Cards menampilkan nomor kartu, kontak terkait, tipe keanggotaan, program loyalitas, saldo poin terkini, serta status keaktifan.](../../../assets/user-manual/pos/pos-membership-cards.webp)

<a id="programs-rewards-and-settlements"></a>
## Program Keanggotaan, Akuntansi Program, dan Penyelesaian Jaringan

Manajer Keanggotaan mengatur tata kelola loyalitas melalui **Membership → Configuration** (serta **Point of Sale → Configuration**):

* **Programs** dan **Member Types**: Menentukan program loyalitas, aturan perolehan poin, tingkatan anggota, dan jenis keanggotaan.
* **Program Accounting**: Memetakan akun liabilitas poin, akun kliring kupon, dan beban penukaran hadiah agar aktivitas loyalitas selalu cocok dengan pembukuan Akuntansi.
* **Network Settlements** (**Membership → Settlements** atau **Point of Sale → Membership → Network Settlements**): Ketika poin atau kupon diperoleh di satu gerai/entitas lalu ditukarkan di gerai lain, jalankan pemeriksaan penyelesaian terhadap operator program untuk membereskan saldo antar-gerai secara akurat. Setiap struk anggota menambahkan transaksi penyelesaian. Di **Membership → Post Settlements**, posting semua transaksi terbuka satu perusahaan hingga tanggal tertentu, masing-masing 200 transaksi per proses. Anda perlu hak akses **Membership Manager** dan manajer akuntansi.

<a id="troubleshooting"></a>
## Mengatasi Kendala Promosi dan Keanggotaan

* **Kode Promo Tidak Berlaku di Kasir**: Jalankan **Promotions → Simulate a Basket** dengan kode gerai dan daftar produk yang sama, lalu pastikan **Campaign** induknya berstatus **Enabled**, berada dalam rentang **Starts on / Ends on**, dan sesuai dengan kode gerai kasir.
* **Kartu Anggota Tidak Ditemukan di Terminal**: Pastikan kartu berstatus **Active** di **Member Cards** dan tergabung pada program yang aktif bagi perusahaan bersangkutan.
* **Tidak Dapat Membuka Settlements atau Program Accounting**: Pastikan akun Anda memiliki peran **Membership Manager** (`membership.group_member_manager`) atau **Retail Manager** (`point_of_sale.group_manager`).
