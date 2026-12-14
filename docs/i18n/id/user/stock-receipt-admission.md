---
schema: 1
id: user/stock-receipt-admission
title: "Validasi penerimaan barang milik perusahaan"
description: "Menerima barang yang disimpan sebagai stok saat Stock Valuation Admission terpasang."
audience: functional
kind: task
module: stock
version: next
lang: id
source_hash: "60acaad19e7450c503ff7b65905b43e8395dcf457e333bd5c660279cb614faa5"
models: []
rpc: []
spec_ids: ["SPEC-STOCKVALENGINE-001", "SPEC-STOCKVALENGINE-015"]
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->
# Validasi penerimaan barang milik perusahaan

Di Inventaris, buka penerimaan dari pemasok lalu periksa perusahaan, lokasi
tujuan, dan jumlah yang diterima. Saat Stock Valuation Admission terpasang,
manajer stok memvalidasi penerimaan barang stok milik perusahaan ke lokasi
internal atau transit perusahaan yang sama. Pastikan perusahaan pada
penerimaan termasuk perusahaan aktif Anda. Validasi mencatat penerimaan fisik
dan mengunci kontrol perusahaan dan produk selama transaksi. Kontrol ini tidak
memuat harga barang.

<a id="resolve-refusal"></a>
## Jika validasi ditolak

Jika hak akses tidak mencukupi, minta manajer stok yang memiliki akses ke
perusahaan dan transfer tersebut untuk memvalidasinya. Jika penguncian valuasi
atau transaksi lain menghalangi penerimaan, muat ulang transfer dan periksa
statusnya sebelum mencoba kembali. Hubungi administrator jika penguncian terus
menghalangi penerimaan. Jika integrasi memproses beberapa transfer dalam satu
transaksi, kirim semuanya dalam satu validasi agar sistem dapat mengunci semua
produk terkait sebelum perpindahan stok.

Jika validasi menolak karena terlalu banyak sumber penerimaan, pecah kelompok
penerimaan menjadi operasi yang lebih kecil. Baris berulang untuk produk yang
sama juga dihitung dalam batas ini. Administrator dapat menyesuaikan batas
baris sumber melalui Parameter Sistem pada menu Teknis dalam rentang yang diizinkan.
