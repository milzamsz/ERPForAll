# PLAN: Build/deploy lambat & CPU 100%

Status: draft untuk diskusi. Belum ada yang diubah. Fase 0 sudah diukur (bagian 1b).

## 1. Temuan di repo (diukur 2026-12-05)

| Fakta | Nilai | Dampak |
|---|---|---|
| Kode Rust | ~1,59 juta baris, 101 workspace member | Skala ini wajar butuh menit, bukan detik |
| `erp-orm` | ~162 rb baris dalam **satu crate**, di dasar graph | Ubah 1 baris di ORM → hampir semua crate di atasnya dikompilasi ulang |
| `erp-cli` | link statis **85 addon** (`erp-addon-*`) | Ubah 1 addon → compile addon itu + `erp-cli` (27 rb baris) + link ulang binary raksasa |
| `erp-cli/build.rs` | hash pohon file addon + `rerun-if-changed` | Ubah file data/static addon pun memicu build ulang `erp-cli` |
| `scripts/install.sh` | default `--release` (opt-level 3, `incremental = false`) | Rebuild memakai optimisasi penuh tanpa incremental: paling lambat. `--fast` (`profile.local`) ada tapi opsional |
| Macro model | ~659 pemakaian di addons | Banyak kode hasil generate + monomorphization → waktu codegen besar |
| Paralelisme | 16 core, cargo default `jobs = 16` | CPU 100% itu **perilaku normal cargo**; yang salah adalah durasinya dan laptop jadi tidak responsif |
| Cache | tidak ada sccache/mold, `target/` 21 GB (debug + release) | Tiap profil/fitur berbeda = set artefak terpisah; tidak ada cache lintas checkout/worktree |
| Fitur berbeda per perintah | tes mengaktifkan `erp-orm/test-faults` | Beralih build ↔ test bisa membuat crate dasar dikompilasi ulang (feature unification) |

## 1b. Hasil Fase 0 (diukur 2026-12-05, `nice 10`, jobs=16, `-p erp-cli --bin erp --timings`)

| Skenario | Waktu | CPU-detik | Catatan |
|---|---|---|---|
| `local` clean | **23 mnt** (1384 s) | 19.491 | ±14 core sibuk terus = CPU 100% |
| `local`, touch `addons/sale` | **13 s** | 14 | hanya `sale`, 3 addon turunannya, `erp-cli` |
| `local`, touch `erp-orm` | **1 mnt 51 s** | 702 | semua addon di atasnya, incremental |
| `--release` setelah `erp-orm` berubah | **32 mnt** (1905 s) | 24.354 | 102 crate dibangun ulang penuh (`incremental = false`) |

Touch hanya mengubah mtime (isi sama), jadi angka `local` di atas adalah batas bawah; edit nyata lebih lama.

Crate terlama (clean `local`): `erp-orm` 1063 s, `base` 986 s, `account` 851 s, `stock` 787 s, **`openssl-sys` 716 s**, `mail` 505 s, `typst-library` 492 s. Link `erp`: ±8 s (linker bukan masalah).

Kesimpulan:
1. **Penyebab terbesar = profil release di `install.sh`.** Ubah sedikit di core → 32 mnt vs 1 mnt 51 s dengan `local`. Satu baris perubahan default menghemat ~95%.
2. **Clean build 23 mnt** terjadi di worktree baru, `cargo clean`, ganti profil/fitur, dan Docker/CI tanpa cache → wajib cache (sccache untuk worktree, cargo-chef/cache mount untuk Docker).
3. **OpenSSL vendored** (`crates/erp-sign-worker`, `features = ["vendored"]`) disengaja (image runtime ramping). `openssl-sys` memakan 716 s CPU di clean build, tetapi berjalan paralel dengan crate lain dan **tidak ada di jalur kritis**, jadi penghematan waktu tembok tidak terukur (klaim lama "hemat 12 mnt" salah). `OPENSSL_NO_VENDOR=1` (hanya dev) lebih menghemat CPU daripada waktu tunggu.
4. Rebuild addon dengan `local` sudah cepat; Fase 3 (pecah ORM, fitur addon) tidak mendesak untuk addon, hanya untuk perubahan core.

## 2. Pembanding

| Proyek | Cara build | Pelajaran untuk kita |
|---|---|---|
| Odoo | Python, tanpa compile. Addon di-import saat start; upgrade = `-u modul` (load data + migrasi) | Kecepatan "deploy" Odoo datang dari **tidak ada compile** dan addon dimuat saat runtime. Kita punya padanannya: addon WASM (`examples/`, `wit/`) |
| forgeerp | Rust, 16 crate, addon compile-in. Docker: layer dependency dipisah (stub `main.rs`). Release `lto=true, codegen-units=1, opt z` | Profil itu justru **lebih lambat** dari kita. Yang patut ditiru hanya layer cache dependency di Docker |
| obvia | Rust 1 crate. CI build image amd64+arm64, push ke Docker Hub; server hanya pull | **Server tidak pernah compile.** Build sekali di CI, deploy = tarik image |
| loco | Framework Rust; starter memakai `Swatinem/rust-cache` di CI, `profile.dev.package."*" debug=false` | Cache target di CI; debug info dependency dimatikan |

Kesimpulan: tidak ada proyek Rust pembanding yang sebesar ini (1,59 jt baris vs puluhan ribu). Masalah kita struktural (graph crate + binary monolit), bukan sekadar setting.

## 3. Solusi bertingkat

### Fase 0 — Ukur dulu (½ hari)
- `cargo build --profile local -p erp-cli --timings` sekali bersih, sekali setelah ubah 1 addon, sekali setelah ubah `erp-orm`. Simpan `target/cargo-timings/*.html`.
- Catat: waktu total, crate terlama, waktu link. Ini baseline semua keputusan di bawah.

### Fase 1 — Tanpa ubah kode (hari ini, dampak besar)
1. **Dev pakai `profile.local`, bukan release.** Jadikan `--fast` default di `install.sh --rebuild`; release hanya untuk deploy/benchmark.
2. **Batasi CPU agar laptop tetap responsif**: `.cargo/config.toml` lokal (tidak di-commit) `[build] jobs = 12`, atau jalankan `nice -n 10 cargo ...`. Waktu build sedikit naik, tapi mesin tidak macet.
3. **Build hanya yang perlu**: `-p erp-cli` / `scripts/check.sh --affected`, bukan seluruh workspace.
4. **sccache** (opsional): membantu saat ganti branch/worktree; tidak membantu incremental biasa.
5. **Linker**: Rust ≥1.90 di x86_64 Linux sudah memakai `rust-lld` (perlu dicek di laporan timings). `mold` hanya kalau link masih >10 detik.

### Fase 2 — Deploy tanpa compile di server (1–2 hari)
- Build sekali di CI (atau satu build host) → artefak binary/Docker image → server hanya pull + restart + `erp ... upgrade`.
- Dockerfile multi-stage dengan `cargo-chef` + `--mount=type=cache` untuk registry dan target.
- Server produksi tidak butuh Rust toolchain sama sekali.

### Fase 3 — Struktural (minggu, perlu keputusan arsitektur)
1. **Fitur addon di `erp-cli`**: `default = semua`, tapi dev bisa `--no-default-features --features addon-stock,...` → link hanya addon yang dikerjakan.
2. **Pecah `erp-orm`** (162 rb baris) jadi bagian stabil (tipe, SQL builder) dan bagian yang sering berubah, supaya perubahan tidak memicu rebuild semua.
3. **Kurangi kode hasil macro**: macro model menghasilkan glue tipis yang memanggil kode non-generik (`dyn`) di crate inti, bukan menyalin logika per model.
4. **Persempit `rerun-if-changed`** di `erp-cli/build.rs` atau pindahkan hashing addon ke saat packaging/runtime.
5. **Jalur Odoo-style**: addon bisnis sebagai WASM yang dimuat runtime → ubah addon = compile addon kecil itu saja, tanpa relink `erp`. Trade-off: performa, kemudahan debug, batas API.

## 4. Keputusan sementara (jawaban 2026-12-05)

- Scope: Fase 0–2 dulu, tanpa perubahan arsitektur.
- Deploy: belum ada → Fase 2 = merancang jalur "build di CI, server hanya pull" sejak awal, bukan memperbaiki yang lama.
- Yang sering diubah: core dan addon sama banyak → perubahan di `erp-orm` tetap akan mahal sampai Fase 3; Fase 1 hanya mengurangi biayanya.
- "Cek log": tidak ada log build yang tersimpan (`install.sh` hanya mencetak `build time` ke layar, tidak ada `target/cargo-timings`, tidak ada OOM di kernel log 7 hari terakhir, tidak ada transkrip build sebelumnya). Angka nyata harus diambil di Fase 0.

## 5. Pertanyaan untuk diskusi

Build/dev
1. "Build" yang lambat itu yang mana: `install.sh` (default release), `--rebuild`, `cargo build`, `scripts/check.sh --tests`, atau web (`pnpm`)? Berapa menit kira-kira?
2. Yang paling sering Anda ubah: core (`erp-orm`, `erp-security`, ...) atau addon?
3. Apakah Anda menjalankan beberapa agent/worktree paralel yang build bersamaan? (Masing-masing punya `target/` sendiri = kali lipat CPU.)
4. Boleh mengorbankan sedikit kecepatan build demi laptop tetap responsif (batas jobs/nice)?

Deploy
5. Deploy ke mana dan bagaimana: Dokploy, Docker di VPS, `install.sh` di server, systemd? Server compile sendiri?
6. Spesifikasi server (core/RAM)? Ada CI (GitHub Actions) yang boleh dipakai untuk build image?
7. Arsitektur target: amd64 saja, atau juga arm64?

Arsitektur
8. Apakah satu binary berisi semua 85 addon wajib, atau boleh build per-deployment hanya addon yang dipakai klien?
9. Seberapa serius jalur addon WASM untuk addon bisnis? Ada batasan performa yang harus dijaga?
10. Memecah `erp-orm` itu perubahan besar lintas PR: ada yang sedang mengerjakan ORM yang bisa bentrok?
11. Target realistis: rebuild setelah ubah 1 addon di bawah berapa detik? Deploy di bawah berapa menit?
