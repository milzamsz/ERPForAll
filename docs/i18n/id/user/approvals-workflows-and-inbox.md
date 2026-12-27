---
schema: 1
id: user/approvals-workflows-and-inbox
title: "Alur Persetujuan Bertingkat dan Kotak Masuk Aktivitas"
description: "Atur tahapan persetujuan, terbitkan revisi kebijakan yang tidak dapat diubah, lalu tinjau, setujui, atau tolak permintaan di My approvals."
audience: "functional"
kind: "task"
module: "approvals"
version: "next"
lang: "id"
source_hash: "6830f525c98e415f8c352c0f86d4f331579a7b517f69b4a95e3eee66aca20697"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Alur Persetujuan Bertingkat dan Kotak Masuk Aktivitas

Klik ikon jam (**Activities**) lalu pilih **My approvals**. Jika perlu memeriksa rincian transaksi, lampiran, atau data akuntansi, buka dokumen asal. Kedua cara ini membuka permintaan yang sama. Administrator mengelola revisi di **Settings → Approval Workflows**.

<a id="roles-and-access"></a>
## Aktifkan tinjauan di aplikasi yang digunakan tim

Administrator **Settings** cukup memasang integrasi yang diperlukan sekali untuk setiap basis data. Pilih perusahaan sebelum mengaktifkan aturan atau menerbitkan alur persetujuan dokumen. Pemasangan integrasi saja tidak otomatis mewajibkan tinjauan baru di semua perusahaan.

| Bidang | Cara mengaktifkan | Langkah berikutnya |
| --- | --- | --- |
| Pembelian | Pilih **Enable approvals** di pengaturan Purchase. | Terbitkan alur persetujuan pesanan pembelian. Untuk permintaan pembelian, aktifkan **Review purchase requests in My approvals** secara terpisah. |
| Penjualan | Pilih **Enable approvals** di pengaturan Sales. | Terbitkan alur persetujuan penawaran. Anda dapat membatasinya berdasarkan nilai atau diskon. Pelanggan tidak dapat memulai tinjauan internal dengan menandatangani penawaran di portal. |
| Akuntansi | Pilih **Enable posting approvals** di pengaturan Accounting. | Terbitkan alur persetujuan posting. Atur **Review budgets and amendments in My approvals** secara terpisah untuk setiap perusahaan. |
| Akuntansi persediaan | Pilih **Install My approvals** di bagian **Inventory accounting**. | Pilih penyesuaian biaya atau perubahan metode biaya di pengaturan perusahaan. Biaya perolehan tambahan (*landed costs*) mengikuti alur penyesuaian biaya. |
| Cuti dan penggantian biaya karyawan | Modul terkait sudah menyertakan layanan persetujuan bersama. | Ajukan permintaan dari formulir cuti atau klaim biaya. Menu tim menyaring isi kotak masuk yang sama. Perusahaan dapat mewajibkan persetujuan terpisah sebelum membayar penggantian biaya. |
| Tinjauan lain dengan tahapan tetap | Pasang layanan bersama melalui integrasi aplikasi atau pasang modul `approvals`. | Di **General Settings**, gunakan **Send new submissions to My approvals** untuk memilih tindakan yang tersedia. Pilihannya mencakup proses penggajian, lembar waktu mingguan, keputusan pembagian dividen, struk kasir yang terlambat diterima, dan usulan pasokan. |

Pengguna internal dapat melihat pengajuan dan keputusan mereka sendiri. Tahap yang menunggu keputusan muncul bagi peninjau yang berwenang di perusahaan pemilik dokumen. Peninjau juga memerlukan akses ke dokumen asal dan peran yang berwenang mengambil keputusan tersebut. Akses ke **Settings** saja tidak memberikan wewenang untuk menyetujui dokumen.

<a id="configure-workflows"></a>
## Pilih cara persetujuan berlaku pada dokumen

Untuk mengatur sendiri alur persetujuan, buka **Settings → Approval Workflows → New**. Pilih perusahaan, **User**, **Write**, model, dan metode. Beri nama alur, pilih mode tinjauan, lalu tambahkan 1 hingga 16 tahap secara berurutan. Beri nama setiap tahap dan tentukan pengguna atau grup peninjaunya. Periksa nama aplikasi atau hak akses yang tercantum sebelum nama grup. Kolom **Approvers** menampilkan pengguna dan grup yang ditetapkan untuk setiap tahap. Simpan draf, periksa tahapannya, lalu klik **Publish**.

- **Persetujuan bawaan** mengikuti aturan modul terkait. Jika hanya memerlukan aturan bawaan, biarkan tinjauan dokumen nonaktif. **Operation policy (keep native review)** mengatur persetujuan terpisah untuk panggilan RPC asal. Kebijakan teknis yang sudah ada tetap berlaku dengan cara ini.
- **Document workflow** mengikat keputusan pada satu versi dokumen tertentu. Persetujuan dari peninjau yang berwenang dapat memenuhi persyaratan bawaan yang setara. Setelah tinjauan selesai, staf menuntaskan konfirmasi atau posting dari dokumen asal.
- **Workflow plus mandatory native review** menambahkan tahap persetujuan manajer jika pesanan mewajibkannya. Konfirmasikan bahwa Anda memang menginginkan tinjauan tambahan ini. Siapkan peninjau berbeda untuk setiap persetujuan dan sisakan satu dari 16 tahap untuk persetujuan tambahan.

Untuk operasi teknis pada data bersama, sistem memeriksa kebijakan semua perusahaan aktif yang dapat diakses pengguna. Penolakan mengalahkan persetujuan. Jika satu perusahaan mewajibkan persetujuan dan perusahaan lain tidak memiliki kebijakan, operasi tersebut tetap memerlukan persetujuan. Sistem mencegah penerbitan alur persetujuan teknis yang tumpang tindih antarperusahaan. Jika grup peninjau berbeda untuk setiap perusahaan, terbitkan alur persetujuan dokumen tersendiri untuk tiap perusahaan.

<a id="choose-the-final-action"></a>
### Pilih tindakan akhir

Secara bawaan, pemohon menyelesaikan konfirmasi atau posting sendiri. Dokumen yang ditolak tetap dalam status semula. Untuk pesanan pembelian, penawaran penjualan, dan entri jurnal, Anda dapat mengaktifkan salah satu atau kedua pilihan berikut pada setiap revisi alur persetujuan dokumen.

- **Execute automatically on final approval** menjalankan konfirmasi atau posting seperti biasa setelah persetujuan terakhir.
- **Cancel the document on rejection** menjalankan pembatalan dokumen seperti biasa setelah penolakan.

Setelah keputusan tersimpan, *worker* menjalankan tugas `base.approval_action`. Pastikan *worker* umum aktif saat Anda menggunakan pilihan ini. *Worker* yang dibatasi hanya untuk tugas tertentu atas nama pengguna tidak dapat menjalankan tugas sistem ini. Sistem memeriksa kembali hak akses pemohon, perusahaan, alur persetujuan, versi dokumen, dan tanda tangan. Lihat hasilnya di kolom **Automatic action** pada bukti persetujuan. Jika pemeriksaan aturan bisnis gagal, keputusan tetap tercatat dalam riwayat. Pemohon masih dapat menggunakan persetujuan tersebut secara manual selama dokumen dan wewenang tetap sesuai.

<a id="purchase-threshold"></a>
### Contoh batas nilai pembelian

Misalnya, perusahaan mewajibkan persetujuan Manajer Pembelian mulai Rp50 juta. Untuk permintaan penawaran (RFQ) senilai Rp100 juta, pilih `purchase.order`, `button_confirm`, dan **Document workflow**. Tetapkan Manajer Pembelian pada tahap pertama, lalu Keuangan pada tahap kedua. Batasi tahap pertama hanya untuk Manajer Pembelian yang berwenang. Staf pembelian mengonfirmasi RFQ, Manajer Pembelian dan Keuangan masing-masing menyetujui satu kali, lalu staf pembelian mengonfirmasi kembali pesanan tersebut. Dua persetujuan itu sudah cukup. Hak akses staf pembelian tetap sama. Jika perlu tinjauan manajer secara terpisah, pilih mode dengan tinjauan tambahan dan siapkan manajer lain yang berwenang.

Persetujuan berlaku untuk nilai yang sudah ditinjau. Jika kenaikan nilai pesanan terkonfirmasi atau berstatus **To Approve** akan memerlukan tinjauan, sistem menolak perubahan. Buat RFQ baru untuk tambahan tersebut. Pesanan yang masih berstatus **To Approve** juga bisa dibatalkan, dikembalikan ke draf, diubah lalu dikonfirmasi ulang. Penurunan nilai tidak memerlukan tinjauan baru.

Untuk penawaran penjualan, gunakan `sale.order` dan `action_confirm`. Sistem membandingkan diskon tertinggi pada baris pesanan dengan diskon efektif seluruh pesanan, lalu memakai nilai yang lebih besar. Penawaran yang memenuhi syarat harus mendapat persetujuan internal sebelum pelanggan dapat menandatanganinya. Mengetik harga satuan yang lebih rendah tidak dihitung sebagai diskon baris.

Untuk meninjau potongan harga yang dimasukkan secara manual, pilih **Highest reduction from the pricelist (%)** (`price_reduction`). Untuk tiap produk, sistem membandingkan harga satuan setelah diskon baris dengan harga acuan sesuai jumlah, satuan, daftar harga, tanggal, dan mata uang pesanan. Sistem memakai persentase penurunan terbesar. Misalnya, harga 98 dengan diskon baris 9% menghasilkan harga akhir 89,18 atau 10,82% di bawah harga acuan 100. Perhitungan ini mengabaikan produk tanpa harga acuan positif, uang muka, judul bagian, dan catatan. Sistem menghitung ulang persentase saat konfirmasi, termasuk saat pelanggan menerima penawaran di portal. Perubahan persentase membatalkan persetujuan tersebut. Aturan diskon yang sudah diterbitkan tetap berlaku seperti sebelumnya.

Setelah konfirmasi, jika kenaikan total, diskon, atau persentase penurunan harga memerlukan tinjauan, ajukan perubahan melalui penawaran baru.

<a id="customer-credit-notes"></a>
### Contoh nota kredit pelanggan

Untuk perusahaan yang menggunakan rupiah, pilih `account.move`, `action_post`, dan **Document workflow**. Di **Applies when**, tetapkan syarat **Document type** sama dengan **Customer Credit Note**. Atur tahap tinjauan seperti pada tabel berikut.

| Tahap | Syarat pada **Include step when** |
| --- | --- |
| Manajer Akuntansi | Kosongkan |
| Manajer Keuangan | Nilai dalam mata uang perusahaan minimal Rp10.000.000 |
| Direktur | Nilai dalam mata uang perusahaan minimal Rp50.000.000 |

Nota kredit senilai Rp9.999.999 hanya memerlukan persetujuan Akuntansi. Nilai Rp10.000.000 hingga Rp49.999.999 memerlukan persetujuan Akuntansi dan Keuangan. Mulai Rp50.000.000, ketiganya wajib menyetujui. Aturan ini tidak mencakup faktur pelanggan, tagihan pemasok, nota kredit pemasok, atau entri jurnal.

Modul Accounting membandingkan nilai absolut setelah konversi pada tanggal akuntansi di draf. Jika bulan tersebut terkunci, sistem memindahkan posting ke tanggal yang masih terbuka. Persetujuan tetap berlaku bila posting berlangsung pada hari lain. Untuk entri jurnal, sistem membandingkan total debit dalam mata uang perusahaan terlepas dari mata uang tiap baris. Pengajuan terhenti jika kurs yang diperlukan tidak tersedia. Aturan posting ini berlaku untuk nota kredit yang dibuat langsung, pengembalian sebagian yang disunting, dan pembalikan penuh. Selama menunggu persetujuan, nota kredit belum dibukukan. Selesaikan posting nota kredit yang telah disetujui agar sistem dapat merekonsiliasi pembalikan penuh. Ajukan dokumen satu per satu jika persyaratan tinjauannya berbeda dalam satu kelompok.

Gunakan grup **AND** dan **OR** di penyunting kondisi. Syarat yang kosong selalu berlaku. Pada `account.move`, aturan ini juga mencakup entri yang langsung dibuat dan diposting untuk pembayaran, rekening koran, penyusutan, penutupan dan penilaian persediaan. Karena entri tersebut tidak bisa menunggu tinjauan, sistem menghentikan seluruh operasi dan menyebutkan nama alur yang menghalanginya. Batasi alur posting dengan **Document type** atau jurnal, termasuk bila ada syarat nilai. Struk penjualan dan pembelian memiliki jenis dokumen tersendiri sehingga tidak termasuk dalam aturan **Vendor Bill**. Ketiga integrasi mendukung nilai dokumen, ID mata uang, dan ID mitra. Purchase dan Accounting juga mendukung nilai dalam mata uang perusahaan. Accounting menambahkan jenis dokumen, status pencocokan pembelian, ID mata uang perusahaan, dan ID jurnal. Untuk nilai uang, Anda dapat menggunakan operator sama dengan, tidak sama dengan, lebih besar, lebih kecil, atau batas inklusif. Untuk ID, jenis dokumen dan status pencocokan, gunakan sama dengan atau tidak sama dengan. Jika batas nilai menggunakan mata uang dokumen, tambahkan syarat mata uang. Sistem menghentikan tindakan jika ada kolom yang tidak didukung, nilai yang tidak valid, atau alur yang cocok tanpa satu pun tahap yang berlaku.

<a id="vendor-bill-match"></a>
### Tinjau selisih pada tagihan pemasok

Aktifkan **Three-Way Bill Matching** di pengaturan Purchase dan **Enable posting approvals** di pengaturan Accounting. Pada alur persetujuan dokumen perusahaan untuk `account.move` dan `action_post`, gabungkan **Document type = Vendor Bill** dan **Purchase Match != Matched** dengan **AND**. Tetapkan peninjau independen lalu terbitkan alur tersebut.

Tagihan untuk 12 unit ketika baru 10 unit diterima tetap berstatus draf hingga ditinjau. Aturan ini mengizinkan posting langsung jika tagihan sesuai. Tagihan yang memuat baris tanpa pesanan asal atau yang tidak bisa dicocokkan juga perlu ditinjau, termasuk bila modul pencocokan belum terpasang. Dokumen jenis lain memiliki status **Not applicable**, jadi pertahankan syarat jenis dokumen. Sistem memeriksa ulang kecocokan saat posting. Jika hasilnya berubah, tarik pengajuan lama lalu ajukan kembali.

<a id="requester-authority"></a>
### Tentukan tahap yang dapat dicakup oleh wewenang pemohon

| Pilihan **Requester authority** | Dampak bila Keuangan memulai alur Pembelian → Keuangan → Direktur |
| --- | --- |
| Require independent approval | Orang lain harus menyetujui ketiga tahap. Ini pilihan bawaan. |
| Skip own approval steps | Sistem melewati tahap Keuangan jika pemohon berwenang pada tahap itu. Pembelian dan Direktur tetap harus menyetujui. |
| Skip through authorized level | Agar wewenang Keuangan juga mencakup Pembelian, isi `1` pada **Covers earlier steps** di tahap kedua. Kosongkan jika Pembelian tetap harus menyetujui secara terpisah. |

Nomor tahap mulai dari 1 dan mengikuti urutan sebelum penyaringan berdasarkan kondisi. Jabatan atau posisi pada tahap berikutnya tidak otomatis memberikan wewenang atas tahap sebelumnya. Untuk tahap yang dilewati, sistem mencatat pemohon, waktu, revisi, dan alasan tanpa menambahkan tanda tangan. Jika wewenang pemohon mencakup semua tahap wajib, tindakan dapat selesai seperti biasa dengan jejak audit. Tindakan yang didelegasikan memerlukan tinjauan independen. Pemohon tidak dapat menyetujui sendiri tahap yang tersisa secara manual.

<a id="workflow-lifecycle"></a>
## Ubah aturan tanpa mengganggu pekerjaan yang sedang berjalan

Klik **Create revision** untuk menyalin alur ke draf baru. Versi saat ini tetap aktif hingga revisi berhasil terbit. Menerbitkan revisi atau mengarsipkan alur akan menutup tinjauan yang masih terbuka, termasuk yang sudah ditandatangani. Dokumen tidak berubah dan pemohon perlu mengajukannya kembali. Riwayat tinjauan dan tanda tangan tetap tersimpan. Untuk menghindari pekerjaan ganda, selesaikan dahulu dokumen mendesak. Saat Anda mengarsipkan kebijakan operasi, permintaan teknis yang belum selesai menjadi kedaluwarsa. Riwayat keputusan tetap tersimpan saat kebijakan diaktifkan kembali.

Menonaktifkan alur opsional bertahap tetap hanya memengaruhi pengajuan baru. Dokumen yang masih menunggu persetujuan bawaan tetap mengikuti aturan semula. Untuk menonaktifkan suatu pilihan, ubah pengaturan perusahaan tanpa menghapus modul. Setelah peningkatan versi, periksa kemungkinan tumpang tindih dengan kebijakan teknis sebelum mengaktifkan alur dokumen. Aturan operasi yang luas mungkin sudah mencakup metode tersebut.

<a id="review-requests-inbox"></a>
## Ajukan, tinjau, dan selesaikan permintaan

1. Ajukan atau konfirmasikan dokumen dari formulir asal. Buka **My requests** untuk melihat tahap dan riwayatnya. Buka **To review** untuk melihat tugas tinjauan Anda atau **Reviewed** untuk melihat keputusan Anda sebelumnya.
2. Buka dokumen asal dan periksa perusahaan, nilai, serta bukti pendukung. Setujui atau tolak tahap saat ini. Berikan alasan saat mengembalikan dokumen. Muat ulang setelah peninjau lain mengambil keputusan.
3. Untuk alur dokumen yang dikonfigurasi sendiri, pemohon mengulangi tindakan yang memerlukan persetujuan setelah tahap terakhir disetujui, kecuali jika pelaksanaan otomatis sudah aktif. Untuk operasi teknis, biarkan dialog awal terbuka lalu klik **Check approval**. Alur dengan tahapan tetap langsung menerapkan keputusan pada dokumen asal.
4. Tarik pengajuan yang sudah tidak sesuai, perbaiki dokumennya, lalu ajukan kembali. Mengirim RFQ atau penawaran yang belum berubah ke mitra tetap mempertahankan tinjauannya. Perubahan nilai, baris dokumen, kelayakan peninjau, atau wewenang persetujuan dapat membatalkan keputusan. Pada tagihan pemasok, struk pembelian, dan nota kredit pelanggan, perubahan nomor rekening penerima, pemilik, bank atau BIC juga dapat membatalkan keputusan. Tanda tangan terdahulu tetap tercatat pada siklus pengajuan semula.
5. Jika pemohon berhalangan, rekan kerja tidak dapat menggunakan tanda tangan dari pengajuan tersebut. Administrator aplikasi dapat menarik pengajuan atas namanya melalui **Withdraw review** pada entri jurnal (Accounting Administrator) atau **Withdraw Approval** pada pesanan pembelian (Purchase / Administrator) atau penawaran (Sales / Administrator). Riwayat mencantumkan administrator tersebut. Rekan kerja lalu mengajukan dokumen sebagai pemohon baru. Jika orang lain membuat dokumen, judul pengajuan mencantumkan nama pembuatnya.

Ikon jam **Activities** menampilkan jumlah tahap yang menunggu keputusan Anda. Tahap tersebut hilang dari daftar tugas saat peninjau lain menyetujui atau menolaknya, pemohon menarik pengajuan, atau hak akses Anda berubah. Klik ikon jam untuk melihat penugasan dan keputusan terbaru. Selama aplikasi terbuka, Anda menerima pemberitahuan jika ada perubahan. Klik salah satu entri untuk membuka bukti persetujuannya.

Pada pesanan pembelian, **To Review** menampilkan dokumen yang menunggu keputusan Anda. **To Approve** menampilkan pesanan yang menunggu persetujuan standar dan menjadi dasar hitungan **Awaiting Approval** di Purchase Overview. Pada permintaan pembelian, pesanan penjualan, dan entri jurnal, gunakan **To Approve** untuk melihat dokumen yang menunggu keputusan Anda. Gunakan **Waiting Approval** untuk melihat semua pengajuan yang masih menunggu persetujuan dan dapat Anda akses. Hapus dahulu filter status lain jika filter tersebut menyembunyikan draf.

Penyesuaian persediaan memerlukan persetujuan Manajer Akuntansi yang berbeda dari penyusun dokumen. Proses *landed cost* selesai setelah seluruh penyesuaian terkait dibukukan. Penyusun atau Manajer Akuntansi dapat menarik penyesuaian atau perubahan metode biaya yang masih menunggu persetujuan atau ditolak. Pengajuan ulang memerlukan keputusan baru. Pada dokumen *landed cost*, gunakan **Withdraw Cost Requests** dan **Submit Cost Requests** dengan hak tulis atas dokumen tersebut. Bagian yang sudah dibukukan tetap berlaku. Saat perencanaan ulang mengganti usulan pasokan, sistem membatalkan tinjauan yang masih tertunda atas usulan lama.

<a id="troubleshooting"></a>
## Jika tinjauan tidak dapat dilanjutkan

Periksa perusahaan aktif, integrasi aplikasi, keanggotaan grup peninjau, akses ke dokumen asal, dan tahap yang tersisa. Setiap persetujuan wajib memerlukan peninjau berbeda yang berwenang. Jika hanya Anda yang tersisa untuk tahap berikutnya, Anda tidak bisa menyetujui tahap sebelumnya. Minta peninjau lain di tahap tersebut untuk menyetujuinya. Jika kebijakan tumpang tindih dengan alur lain, persempit cakupannya atau ganti kebijakan setelah menyelesaikan pekerjaan yang tertunda. Periksa dokumen asal sebelum mencoba kembali pembayaran atau posting. Jika posting otomatis terhenti, proses yang memicunya juga belum selesai. Misalnya, posting tagihan dengan periode layanan turut membukukan entri penangguhannya. Kecualikan jurnal otomatis perusahaan dari alur entri jurnal.

Lihat [penggantian biaya karyawan](https://github.com/IndoERP/ERPForAll/blob/main/docs/expenses.md) dan [daftar periksa integrasi](https://github.com/IndoERP/ERPForAll/blob/main/docs/approval-integrations.md).
