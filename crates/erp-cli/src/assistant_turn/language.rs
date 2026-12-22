// SPDX-License-Identifier: MIT OR Apache-2.0
//! Language for this reply's captions and notices, independent of the user's ERP settings.

pub(super) fn indonesian(message: &str, account: &str) -> bool {
    let text = message.to_ascii_lowercase();
    if text.contains("in english") || text.contains("bahasa inggris") {
        return false;
    }
    if text.contains("in indonesian") || text.contains("bahasa indonesia") {
        return true;
    }
    // A quoted place or product name alone should not change the language.
    let mut hints = 0;
    for word in text.split(|c: char| !c.is_alphabetic()) {
        match word {
            "tampilkan" | "tunjukkan" | "buatkan" | "ringkas" | "bandingkan" | "hitungkan"
            | "berapa" | "bagaimana" | "tolong" | "dasbor" => return true,
            "saya" | "ingin" | "mau" | "buat" | "pakai" | "gunakan" | "untuk" | "dan"
            | "jumlah" | "hitung" | "pesanan" | "penjualan" | "perusahaan" | "bulan" | "grafik"
            | "tabel" | "dari" | "sampai" | "yang" | "dengan" | "tanpa" => {
                hints += 1;
                if hints >= 2 {
                    return true;
                }
            }
            _ => {}
        }
    }
    account.starts_with("id")
}

#[cfg(test)]
mod tests {
    use super::indonesian;

    #[test]
    fn language_cues_apply_to_one_reply_and_explicit_preferences_win() {
        assert!(indonesian("Buat dashboard sales untuk rapat", "en_US"));
        assert!(indonesian("Tampilkan pesanan", "en_US"));
        assert!(indonesian("Chart orders in Indonesian", "en_US"));
        assert!(!indonesian("Tampilkan grafik in English", "id_ID"));
        assert!(!indonesian("Orders from Indonesia", "en_US"));
        assert!(indonesian("Dashboard", "id_ID"));
        assert!(!indonesian("Dashboard", "en_US"));
    }
}
