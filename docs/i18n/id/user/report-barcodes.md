---
schema: 1
id: user/report-barcodes
title: "Barcode pada laporan cetak"
description: "Mencetak barcode laporan, memahami mode ASCII lengkap dan GS1, serta menangani kesalahan perenderan."
audience: functional
kind: task
module: web
version: next
lang: id
source_hash: "681c12aadc13a3ac2e0d405b019442f3ba9355a14d8c1a12996d003c425df882"
models: []
rpc: []
spec_ids: ["SPEC-RPTBARCODE-029", "SPEC-RPTBARCODE-037", "SPEC-RPTBARCODE-038", "SPEC-RPTBARCODE-039"]
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->
# Barcode pada laporan cetak

Templat laporan menentukan jenis kode. Data Matrix dan QR adalah format yang berbeda: permintaan
Data Matrix mencetak simbol ECC200 persegi, termasuk saat templat memakai nama `ECC200DataMatrix`.
Perender tidak mengganti kode yang gagal dengan format lain. Pilihan laporan dan label bergantung
pada addon yang terpasang; dukungan pengode tidak menambahkan panduan pencetakan label.

<a id="printing"></a>
## Mencetak dan memindai

Cetak dengan ukuran sebenarnya dan jaga area kosong di sekeliling simbol. Data Matrix menyertakan
margin selebar satu modul dan tidak memiliki teks keterangan. Minta pembuat laporan menyesuaikan
resolusi printer pada templat dengan printer Anda. Jika kode tidak muat, perbesar kotaknya; jangan
meregangkan PDF.

Gunakan pemindai yang diatur untuk Data Matrix. Kode biasa dapat memuat Unicode, tetapi penanganan
pengodean karakter berbeda antar pemindai. Bandingkan hasil pemindaian dengan nilai rekaman asli
menggunakan printer dan pemindai Anda sebelum memakai tata letak label untuk kegiatan operasional.
Dukungan pengode laporan tidak membuktikan kompatibilitas perangkat keras.

<a id="gs1"></a>
## Label GS1

GS1 Data Matrix dan GS1-128 memerlukan opsi templat secara eksplisit; awalan angka saja tidak mengaktifkannya.
Pembuat laporan menyediakan string elemen GS1, memvalidasi pengenal aplikasi dan digit pemeriksa,
serta menempatkan pemisah grup yang diperlukan. Pengode menambahkan penanda GS1 dan mempertahankan
data yang diberikan. Mode ini menerima ASCII yang dapat dicetak dan pemisah grup; karakter lain
ditolak.

<a id="linear"></a>
## Kode linear

Extended39 memuat huruf kecil dan karakter ASCII lainnya. Atur pemindai untuk Code39 dengan ASCII
lengkap; Code39 biasa tetap memakai alfabet standarnya. Karakter kontrol ditampilkan sebagai escape
heksadesimal pada keterangan cetak, sedangkan kode mempertahankan data aslinya.

ITF14 menyertakan batang penyangga di atas dan di bawah kode. Pembuat laporan dapat mengatur
ketebalannya dari 2 hingga 10 modul sempit. Batang tetap berada di dalam kotak kode; jika kotak terlalu
pendek, perenderan berhenti dengan pesan kesalahan. Profil ini mendukung pencetakan tanpa pelat.
Pastikan ukuran fisik label sesuai persyaratan mitra dagang Anda; dukungan pengode saja tidak
menyertifikasi label untuk setiap penerapan GS1.

<a id="errors"></a>
## Saat kode tidak dapat dicetak

Nilai yang tidak didukung, panjang berlebih, atau kotak yang terlalu kecil menghentikan perenderan
dengan pesan kesalahan. Berikan pesan tersebut dan rekaman terkait kepada pembuat laporan agar nilai
atau templat dapat diperbaiki. Perender tidak memendekkan nilai atau menggantinya dengan QR, Code 128,
atau teks biasa secara diam-diam.
