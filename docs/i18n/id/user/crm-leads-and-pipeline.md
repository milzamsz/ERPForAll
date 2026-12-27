---
schema: 1
id: user/crm-leads-and-pipeline
title: "CRM: Prospek (Leads), Pipeline, Peluang, Prakiraan, dan Penawaran"
description: "Mencatat dan memberi skor prospek dari CRM Overview, mengelola peluang lintas tahap pipeline, mengatur aturan penugasan & skor, memantau prakiraan dan kuota, serta membuat Penawaran Penjualan langsung dari peluang."
audience: "functional"
kind: "task"
module: "crm"
version: "next"
lang: "id"
source_hash: "fed71770f1331a67d071f0b8a7c1d3f70bd049ca254041d3965793497e8075b8"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# CRM: Prospek (Leads), Pipeline, Peluang, Prakiraan, dan Penawaran

Aplikasi **CRM** (`crm` dan `sale_crm`) mengelola corong pra-penjualan dari pertanyaan masuk pertama hingga penawaran dimenangkan: mencatat prospek dari **CRM Overview**, mengkualifikasi serta memberi skor peluang lintas tahap pipeline yang dapat disesuaikan, memantau kuota dan laporan konversi, serta membuat **Penawaran Penjualan (Sales Quotations)** langsung dari peluang.

<a id="before-starting"></a>
## Prasyarat dan Peran

* **Salesperson (`sales_team.group_sale_salesman`)**: Membuka **CRM Overview**, mengirim prospek baru, mengelola prospek dan peluang pada tahap pipeline, menautkan **Business Accounts** dan **Contacts**, serta membuat penawaran dari peluang.
* **Sales Manager (`sales_team.group_sale_manager`)**: Mengatur **Pipelines**, **Stages**, **Sales Teams**, **Assignment and Scoring Rules**, dan **Sales Quotas** di **CRM → Configuration**, serta meninjau laporan prakiraan dan konversi tim.

<a id="crm-overview-and-submit-lead"></a>
## Memulai dari CRM Overview dan Mengirim Prospek

Mengklik **CRM** di bilah samping langsung membuka **CRM Overview** (`CRM → Overview`) sebagai dasbor operasional bagi setiap tenaga penjual:

1. Tinjau kartu ringkasan langsung **Open leads**, **Open opportunities**, dan **Follow-ups due**, berdampingan dengan ringkasan **Pipeline by stage** per pipeline dan daftar **My follow-ups**.
2. Klik **+ Submit Lead** langsung di header **CRM Overview** untuk membuka dialog wizard **Submit Lead** tanpa meninggalkan dasbor:
   * Isi **Enquiry or lead name**, serta opsional **Business Name**, **Contact Name**, **Email**, dan **Phone**.
   * Pastikan **Company**, pilih **Source**, **Region**, dan **Next Step**, lalu klik **Submit Lead**.
3. ERPForAll langsung mencatat prospek tersebut, menjalankan **Assignment and Scoring Rules** aktif untuk menghitung **Lead Score** serta menetapkan **Sales Team**, lalu memperbarui angka dasbor. **Source** dengan nama yang sama dengan sumber kampanye yang sudah ada ikut dihitung di **Campaign Attribution**.

![CRM Overview menyatukan penghitung prospek dan peluang terbuka, ringkasan tahap pipeline, tindak lanjut pribadi, serta tombol Submit Lead satu klik.](../../../assets/user-manual/sales/crm-overview.webp)

<a id="pipeline-and-opportunities"></a>
## Mengkualifikasi Prospek dan Mengelola Pipeline

1. Buka **CRM → Leads** untuk menyaring pertanyaan masuk berdasarkan **Lead Score**, **Source**, **Sales Team**, dan **Next Activity**. Ubah prospek terkualifikasi menjadi peluang agar masuk ke pipeline penjualan. Daftar dibuka dengan filter **Open**. Pilih **Lost** untuk menemukan dan membuka kembali prospek yang kalah.
2. Buka **CRM → Pipeline** (atau **CRM → All Opportunities**) untuk mengelola kesepakatan aktif melalui tampilan **Kanban**, **List**, **Pivot**, dan **Graph**:
   * Pantau **Expected Revenue**, **Probability**, **Stage** (misalnya *Prospecting*, *Qualification*, *Proposal*, *Negotiation*), **Expected Close**, dan **Salesperson**.
   * Tautkan setiap kesepakatan ke **Business Account** (**CRM → Business Accounts**) dan **Contacts** (**CRM → Contacts**) agar penawaran dan faktur berbagi data master yang rapi.
   * Gunakan **Chatter** dan **Activities** pada prospek atau peluang untuk mencatat hasil panggilan, menjadwalkan tindak lanjut, serta melampirkan proposal (mendukung unggah HTTP streaming hingga 128 MiB).
   * Gunakan **Actions → Duplicate** untuk menyiapkan transaksi serupa. Salinan berada di tahap pertama dan terbuka dengan pelanggan, kontak serta nilai yang sama, tanpa hasil akhir peluang semula.
3. Minta **Sales Manager** menghapus data duplikat, uji coba atau spam agar tidak memengaruhi tingkat konversi dan kemenangan. Buka kembali peluang yang sudah dimenangkan sebelum menghapusnya. Jika sudah tertaut ke penawaran atau pesanan, tandai **Lost** karena peluang tidak bisa dihapus.
4. Peluang yang menang terkunci. **Sales Manager** masih bisa mengoreksi **Sales Team** dan tenaga penjual yang berhak atas hasilnya. Tanggal penutupan dan nilai kemenangan tetap sama. Untuk koreksi lain, pilih **Reopen**. Kemenangan berikutnya akan dihitung pada tanggal yang baru.

![CRM Pipeline melacak peluang terbuka, pelanggan, tahap, perkiraan pendapatan, tanggal penutupan, dan status kesepakatan pada tampilan daftar maupun kanban.](../../../assets/user-manual/sales/crm-pipeline.webp)

<a id="quotations-from-opportunities"></a>
## Membuat Penawaran Penjualan dari Peluang

Saat `sale_crm` terpasang, tenaga penjual dapat mengubah peluang aktif langsung menjadi penawaran komersial:

1. Buka peluang di **CRM → Pipeline** (atau **All Opportunities**) lalu klik **New Quotation**.
2. ERPForAll membuka draf **Sales Quotation** yang otomatis terisi pelanggan, tim penjualan, dan tenaga penjual dari peluang terkait.
3. Tambahkan baris produk, terapkan daftar harga atau template penawaran, lalu konfirmasi pesanan saat disepakati (lihat [Penawaran Penjualan, Pengiriman, Penagihan Faktur, dan Retur](work-with-customers.md)).
4. Kembali ke peluang kapan saja untuk memantau penawaran tertaut melalui tombol pintarnya, lalu tandai **Won** saat menang atau catat alasan kekalahan terstruktur saat **Lost**. Konfirmasi penawaran tertaut mengubah status peluang menjadi **Won**, termasuk jika sebelumnya **Lost**.
5. Penugasan ulang peluang tidak mengubah tenaga penjual yang tercantum pada penawaran. Ubah juga **Salesperson** pada penawaran jika pemilik baru perlu melanjutkannya. Sebelum itu, tenaga penjual lama masih dapat mengonfirmasi atau membatalkan penawaran sehingga status peluang ikut berubah.

<a id="rules-and-reporting"></a>
## Aturan Penugasan, Kuota, dan Pelaporan CRM

* **Assignment and Scoring Rules** (**CRM → Configuration → Assignment and Scoring Rules**): Tetapkan aturan berurutan berdasarkan **Lead Source** dan **Region** untuk menugaskan prospek secara otomatis ke **Sales Team** dan menambahkan **Score Points**. Aturan berlaku untuk prospek tanpa tim dan tenaga penjual. Jika prospek sudah menyebut tim, hanya aturan tim tersebut yang dapat menugaskannya.
* **Pipelines, Stages & Quotas** (**CRM → Configuration**): Sesuaikan **Pipelines**, **Stages**, **Sales Teams**, dan **Sales Quotas** berkala.
* **CRM Reporting** (**CRM → Reporting**): Pantau kinerja komersial melalui **Sales Forecast**, **Quota Attainment**, **Pipeline Analysis**, **Sales Conversion**, **Lost Opportunities**, **Time in Stage**, dan **Forecast Changes**.

![Assignment and Scoring Rules merutekan prospek masuk ke tim penjualan secara otomatis sekaligus menghitung skor prospek berdasarkan sumber dan wilayah.](../../../assets/user-manual/sales/crm-lead-rules.webp)

<a id="troubleshooting"></a>
## Mengatasi Kendala Alur Kerja CRM

* **Prospek Tidak Tertugas Otomatis**: Buka **CRM → Configuration → Assignment and Scoring Rules**, pastikan aturan berstatus **Active**, serta periksa **Sequence**, **Match Lead Source**, dan **Match Region**. Prospek yang dibuat dengan **Salesperson** atau **Sales Team** lain tetap mengikuti pilihan tersebut.
* **Menu CRM Tidak Muncul**: Pastikan addon `crm` (dan `sale_crm`) sudah terpasang serta akun pengguna memiliki minimal peran **Salesperson** di **Settings → Users & Companies → Users**.
