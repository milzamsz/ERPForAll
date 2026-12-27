// SPDX-License-Identifier: MIT OR Apache-2.0
//! Preserve complete observations, never edit a number out of a claim. A line
//! break can occur between a number and its unit, so join soft wraps first.
use super::qualitative;

fn safe(sentence: &str, order_count: bool) -> bool {
    if !sentence.starts_with(char::is_uppercase)
        || !sentence.ends_with(['.', '!', '?'])
        || sentence.len() > 480
        || !sentence
            .chars()
            .all(|c| c.is_ascii_alphabetic() || " .,?!'’()–—-".contains(c))
        || !qualitative(sentence)
    {
        return false;
    }
    // Amounts can be expressed entirely in words. A trailing connector can
    // also indicate a value broken across a paragraph or a Markdown block.
    const QUANTIFIED: &str = "rp idr usd eur rupiah dolar dollars sejuta semiliar sepertiga seperempat seperlima puluhan ratusan ribuan jutaan miliaran berlipat kali persentase percentage tripled quadrupled halved quarter times dozen third fourth hundreds thousands millions";
    const INCOMPLETE: &str = "sebesar sebanyak senilai sejumlah berjumlah menjadi mencapai sekitar sehingga dari hingga sejak by from to at about around reached of";
    let mut count = 0;
    let mut last = "";
    let lowercase = sentence.to_ascii_lowercase();
    for word in lowercase
        .split(|c: char| !c.is_ascii_alphabetic())
        .filter(|w| !w.is_empty())
    {
        if QUANTIFIED.split_ascii_whitespace().any(|w| w == word) {
            return false;
        }
        // The preceding clause may have been removed with a numeric claim.
        if count == 0 && matches!(word, "namun" | "tetapi" | "however" | "but") {
            return false;
        }
        if order_count
            && matches!(
                word,
                "produktif" | "produktivitas" | "produktifitas" | "productive" | "productivity"
            )
        {
            return false;
        }
        count += 1;
        last = word;
    }
    count >= 3 && !INCOMPLETE.split_ascii_whitespace().any(|w| w == last)
}

/// Empty when the provider supplied no safe standalone interpretation.
pub(super) fn interpretation(raw: &str, id: bool, order_count: bool) -> String {
    let text = observations(raw, order_count);
    if text.is_empty() {
        return text;
    }
    let heading = if id {
        "Analisis AI"
    } else {
        "AI interpretation"
    };
    format!("\n\n**{heading}**\n\n{text}")
}

pub(in crate::assistant_turn) fn observations(raw: &str, order_count: bool) -> String {
    let mut kept = Vec::new();
    let mut paragraph = String::new();
    let mut fenced = false;
    for line in raw.lines().chain([""]) {
        let line = line.trim();
        if line.starts_with("```") || line.starts_with("~~~") {
            fenced = !fenced;
        }
        let bullet = line
            .strip_prefix("- ")
            .or_else(|| line.strip_prefix("* "))
            .or_else(|| line.strip_prefix("• "));
        let text = bullet.unwrap_or(line);
        let plain = text.trim_end_matches(['*', '_']);
        let heading = !plain.ends_with(['.', '!', '?'])
            && ((text.starts_with("**") && text.ends_with("**"))
                || (text.starts_with("__") && text.ends_with("__"))
                || text.starts_with("Tabel ERP")
                || text.starts_with("Catatan untuk direksi")
                || text.starts_with("ERP table"));
        let skip = fenced
            || heading
            || line.is_empty()
            || line.starts_with(['#', '>', '~'])
            || line.contains(['|', '`', '<', '>', '[', ']'])
            || plain.ends_with(':');
        if skip || bullet.is_some() {
            for sentence in paragraph.split_inclusive(['.', '!', '?']) {
                let sentence = sentence.trim();
                if safe(sentence, order_count) && !kept.iter().any(|s| s == sentence) {
                    kept.push(sentence.to_owned());
                    if kept.len() == 3 {
                        break;
                    }
                }
            }
            paragraph.clear();
            if kept.len() == 3 {
                break;
            }
        }
        if !skip {
            let prose = text.replace("**", "").replace("__", "");
            paragraph.push_str(&prose);
            paragraph.push(' ');
        }
    }
    kept.join(" ")
}
