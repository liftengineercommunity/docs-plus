//! 文字列の正規化・検索語の分割・抜粋（docs- の text.rs から移植）。

use serde::Serialize;
use unicode_normalization::UnicodeNormalization;

/// 正規化（NFKC）。全角英数と半角を同じにする。
pub fn normalize(s: &str) -> String {
    s.nfkc().collect()
}

/// 検索用の正規化: NFKC にして小文字にする。索引と検索語の両方にかける（SPEC 5.2）。
pub fn fold(s: &str) -> String {
    normalize(s).to_lowercase()
}

/// 検索語を空白で分割する（正規化・重複除去済み。大文字小文字は保つ）。
pub fn terms(query: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in normalize(query).split_whitespace() {
        if !out.iter().any(|o| o == t) {
            out.push(t.to_string());
        }
    }
    out
}

/// 検索語の正規形: NFKC・小文字にし、語を並べ替えて空白でつなぐ（「エラー 決済」と「決済 エラー」を同じにする）。
pub fn normalize_query(query: &str) -> String {
    let mut t: Vec<String> = terms(query).into_iter().map(|t| t.to_lowercase()).collect();
    t.sort();
    t.dedup();
    t.join(" ")
}

/// 抜粋の1区間。`hit: true` は検索語に一致した部分。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Segment {
    pub text: String,
    pub hit: bool,
}

fn lower_char(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// 本文から、最初に一致した箇所の前後を抜き出す。一致した語は `hit: true` の区間になる。
/// `len` は抜き出す文字数（`…` を除く）。一致箇所の前に `len / 3`、残りを後ろに取る。
/// 本文の端に寄ったときは、反対側を延ばして `len` 文字にそろえる。
pub fn excerpt(body: &str, terms: &[String], len: usize) -> Vec<Segment> {
    let chars: Vec<char> = body
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .collect();
    let lower: Vec<char> = chars.iter().map(|&c| lower_char(c)).collect();

    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for term in terms {
        let t: Vec<char> = term.chars().map(lower_char).collect();
        if t.is_empty() || t.len() > lower.len() {
            continue;
        }
        let mut i = 0;
        while i + t.len() <= lower.len() {
            if lower[i..i + t.len()] == t[..] {
                ranges.push((i, i + t.len()));
                i += t.len();
            } else {
                i += 1;
            }
        }
    }
    if ranges.is_empty() {
        return Vec::new();
    }
    ranges.sort();
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for r in ranges {
        match merged.last_mut() {
            Some(last) if r.0 <= last.1 => last.1 = last.1.max(r.1),
            _ => merged.push(r),
        }
    }

    let first = merged[0].0;
    let end = (first.saturating_sub(len / 3) + len).min(chars.len());
    let start = end.saturating_sub(len);

    let mut segs = Vec::new();
    let mut push = |text: String, hit: bool| {
        if !text.is_empty() {
            segs.push(Segment { text, hit });
        }
    };
    if start > 0 {
        push("…".into(), false);
    }
    let mut pos = start;
    for &(s, e) in merged.iter().filter(|(s, e)| *e > start && *s < end) {
        let s = s.max(start);
        let e = e.min(end);
        if s > pos {
            push(chars[pos..s].iter().collect(), false);
        }
        push(chars[s..e].iter().collect(), true);
        pos = e;
    }
    if pos < end {
        push(chars[pos..end].iter().collect(), false);
    }
    if end < chars.len() {
        push("…".into(), false);
    }
    segs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excerpt_highlights_terms() {
        let segs = excerpt("Tauri で デプロイ 手順を書く", &["デプロイ".into()], 30);
        assert!(segs.iter().any(|s| s.hit && s.text == "デプロイ"));
    }

    #[test]
    fn excerpt_is_case_insensitive() {
        let segs = excerpt("Use SQLite FTS5", &["sqlite".into()], 30);
        assert!(segs.iter().any(|s| s.hit && s.text == "SQLite"));
    }

    #[test]
    fn excerpt_adds_ellipsis_when_cut() {
        let body = format!("{}目印{}", "あ".repeat(50), "い".repeat(50));
        let segs = excerpt(&body, &["目印".into()], 15);
        assert_eq!(segs.first().unwrap().text, "…");
        assert_eq!(segs.last().unwrap().text, "…");
    }

    #[test]
    fn excerpt_has_fixed_length() {
        let chars = |segs: &[Segment]| -> usize {
            segs.iter()
                .filter(|s| s.text != "…")
                .map(|s| s.text.chars().count())
                .sum()
        };
        let body = format!("{}目印{}", "あ".repeat(200), "い".repeat(200));
        assert_eq!(chars(&excerpt(&body, &["目印".into()], 120)), 120);
        // 先頭の近くで当たっても、後ろを延ばして同じ長さにする
        let body = format!("目印{}", "い".repeat(200));
        let segs = excerpt(&body, &["目印".into()], 120);
        assert_eq!(chars(&segs), 120);
        assert_ne!(segs.first().unwrap().text, "…");
        // 末尾の近くでも同じ
        let body = format!("{}目印", "あ".repeat(200));
        assert_eq!(chars(&excerpt(&body, &["目印".into()], 120)), 120);
    }

    #[test]
    fn terms_are_normalized() {
        assert_eq!(terms("ＡＢＣ  abc ＡＢＣ"), vec!["ABC", "abc"]);
    }

    #[test]
    fn query_is_order_independent() {
        assert_eq!(
            normalize_query("決済 エラー"),
            normalize_query("エラー  決済")
        );
        assert_eq!(fold("ＡＰＩ"), "api");
    }
}
