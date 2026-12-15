//! 文書の作法（SPEC 5.8 / 5.6）。docs- の rules.rs から移植し、値を SPEC_DIFF B にそろえた。
//!
//! - タグは正規化する（NFKC・小文字・空白は `-`）。表記ゆれ（区切りや長音、末尾の s だけが違うタグ）を見つける。
//! - summary には長さの上限を設ける（検索結果の大きさと質を保つ）。
//! - 秘密情報らしき文字列を見つける。AI の書き込みでは拒否し、audit では問題として出す。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;

use crate::text;

/// summary の上限（文字数）。SPEC_DIFF B: 80 文字・1行
pub const SUMMARY_MAX_CHARS: usize = 80;
/// 検索語として記録する長さの上限（文章を貼り付けた検索は記録しない）
pub const QUERY_LOG_MAX_CHARS: usize = 64;

/// タグの正規化: NFKC、前後の空白を除く、小文字、空白の並びは `-`。
pub fn normalize_tag(tag: &str) -> String {
    text::normalize(tag)
        .trim()
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("-")
}

/// 正規化して重複と空を除く。
pub fn normalize_tags(tags: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in tags
        .iter()
        .map(|t| normalize_tag(t))
        .filter(|t| !t.is_empty())
    {
        if !out.contains(&t) {
            out.push(t);
        }
    }
    out
}

/// 表記ゆれの比較用の鍵。区切り記号と長音を除き、末尾の `s` を落とす
/// （`ci-cd` と `cicd`、`runbook` と `runbooks`、`サーバー` と `サーバ`）。
pub fn tag_key(tag: &str) -> String {
    let key: String = normalize_tag(tag)
        .chars()
        .filter(|c| !matches!(c, '-' | '_' | '.' | '・' | '/' | 'ー' | '〜' | '~'))
        .collect();
    match key.strip_suffix('s') {
        // 「s」「ss」のような短いタグは落とさない
        Some(stem) if stem.chars().count() >= 2 && !stem.ends_with('s') => stem.to_string(),
        _ => key,
    }
}

/// 表記ゆれのまとまり（鍵が同じで表記が違うタグの組）。
pub fn tag_variants<'a>(tags: impl IntoIterator<Item = &'a str>) -> Vec<Vec<String>> {
    let mut groups: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for t in tags {
        let key = tag_key(t);
        if !key.is_empty() {
            groups.entry(key).or_default().insert(t.to_string());
        }
    }
    groups
        .into_values()
        .filter(|g| g.len() > 1)
        .map(|g| g.into_iter().collect())
        .collect()
}

/// 新しいタグが既存のタグと表記ゆれしていれば、その既存のタグ。
pub fn variant_of<'a>(tag: &str, existing: &'a [String]) -> Option<&'a str> {
    let key = tag_key(tag);
    existing
        .iter()
        .find(|e| e.as_str() != tag && tag_key(e) == key)
        .map(|e| e.as_str())
}

/// summary の問題（長すぎる・複数行）。問題が無ければ None。
pub fn summary_problem(summary: &str) -> Option<String> {
    if summary.contains('\n') {
        return Some("summary は1行にしてください".into());
    }
    let n = summary.chars().count();
    (n > SUMMARY_MAX_CHARS).then(|| {
        format!("summary が長すぎます（{n}文字。{SUMMARY_MAX_CHARS}文字まで）。詳しいことは本文に書いてください")
    })
}

/// 見つかった秘密情報らしき文字列。値そのものは返さず、伏せた形だけ持つ。
#[derive(Debug, Clone, Serialize)]
pub struct SecretHit {
    /// どの項目か（文書 / reason / コミットメッセージ など）
    pub field: String,
    /// 複数行なら何行目か（1始まり）
    pub line: Option<usize>,
    /// 種類（GitHub トークン など）
    pub kind: &'static str,
    /// 先頭と末尾だけを残して伏せたもの
    pub masked: String,
}

impl std::fmt::Display for SecretHit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.line {
            Some(l) => write!(
                f,
                "{} の {l} 行目: {}（{}）",
                self.field, self.kind, self.masked
            ),
            None => write!(f, "{}: {}（{}）", self.field, self.kind, self.masked),
        }
    }
}

struct Pattern {
    kind: &'static str,
    re: Regex,
    /// 値の部分のキャプチャ番号（0 なら全体）
    group: usize,
}

/// 秘密情報のパターン。SPEC_DIFF B の6種（AWS・GitHub・秘密鍵・sk- 形式・Slack・署名つき URL）に、
/// docs- で実際に引っかかったものを足している。
static PATTERNS: LazyLock<Vec<Pattern>> = LazyLock::new(|| {
    let p = |kind, re: &str, group| Pattern {
        kind,
        re: Regex::new(re).expect("秘密情報のパターン"),
        group,
    };
    vec![
        p(
            "秘密鍵",
            r"-----BEGIN (?:RSA |EC |DSA |OPENSSH |PGP |ENCRYPTED )?PRIVATE KEY-----",
            0,
        ),
        p("AWS アクセスキー", r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b", 0),
        p(
            "GitHub トークン",
            r"\b(?:gh[pousr]_[A-Za-z0-9]{36,}|github_pat_[A-Za-z0-9_]{60,})\b",
            0,
        ),
        p("Slack トークン", r"\bxox[abprs]-[A-Za-z0-9-]{10,}", 0),
        p(
            "Slack Webhook",
            r"https://hooks\.slack\.com/services/[A-Za-z0-9/]{20,}",
            0,
        ),
        p("Anthropic API キー", r"\bsk-ant-[A-Za-z0-9_-]{20,}", 0),
        p("OpenAI API キー", r"\bsk-(?:proj-)?[A-Za-z0-9_-]{20,}", 0),
        p("Google API キー", r"\bAIza[0-9A-Za-z_-]{35}\b", 0),
        p("Stripe キー", r"\b(?:sk|rk)_live_[0-9A-Za-z]{20,}", 0),
        p(
            "JWT",
            r"\beyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}",
            0,
        ),
        p(
            "URL に埋め込んだパスワード",
            r"\b[a-zA-Z][a-zA-Z0-9+.-]*://[^/\s:@]+:([^/\s@]{3,})@",
            1,
        ),
        p(
            "署名つき URL",
            r"[?&](?:X-Amz-Signature|X-Goog-Signature|sig|signature)=([A-Za-z0-9%/+=_-]{16,})",
            1,
        ),
        p(
            "パスワード・秘密の値",
            r#"(?i)\b(?:password|passwd|pwd|secret|api[_-]?key|access[_-]?token|auth[_-]?token|client[_-]?secret|private[_-]?key)\b["']?\s*[:=]\s*["']?([^\s"'`,;]{8,})"#,
            1,
        ),
    ]
});

/// ダミーの値（説明のための例）は秘密情報として扱わない。
fn looks_like_placeholder(value: &str) -> bool {
    let lower = value.to_lowercase();
    if [
        "xxx",
        "***",
        "...",
        "…",
        "example",
        "dummy",
        "sample",
        "your",
        "placeholder",
        "changeme",
        "redacted",
    ]
    .iter()
    .any(|w| lower.contains(w))
    {
        return true;
    }
    if value.starts_with(['<', '$', '{', '%']) || value.ends_with('>') {
        return true;
    }
    // 同じ文字が6つ以上続く（AAAAAA… など）
    let chars: Vec<char> = value.chars().collect();
    chars.windows(6).any(|w| w.iter().all(|c| *c == w[0]))
}

fn mask(value: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    if chars.len() <= 8 {
        return "…".into();
    }
    let head: String = chars[..4].iter().collect();
    let tail: String = chars[chars.len() - 2..].iter().collect();
    format!("{head}…{tail}")
}

/// 文字列の中の秘密情報らしき文字列を探す。
pub fn find_secrets(field: &str, value: &str) -> Vec<SecretHit> {
    let multiline = value.contains('\n');
    let mut hits = Vec::new();
    for (i, line) in value.lines().enumerate() {
        for p in PATTERNS.iter() {
            for caps in p.re.captures_iter(line) {
                let Some(m) = caps.get(p.group) else { continue };
                if looks_like_placeholder(m.as_str()) {
                    continue;
                }
                hits.push(SecretHit {
                    field: field.to_string(),
                    line: multiline.then_some(i + 1),
                    kind: p.kind,
                    masked: mask(m.as_str()),
                });
            }
        }
    }
    hits
}

/// `query_has_secret` が調べる検索語（ラベルを含む元の語）の長さの上限。
/// 記録する語は 64 文字までなので、ラベルを足してもふつうは収まる。256 文字なら語は最大 128 個で、
/// つなぐ文字数は約 36 万に収まる。
pub const QUERY_SECRET_SCAN_MAX_CHARS: usize = 256;

/// 検索語に秘密情報らしきものがあるか。
///
/// 空白や `[ ]` で分けて書かれた秘密情報も拾うため、隣り合う語の並び（2 語から全部の語まで）を
/// つないだ形も調べる。全部の語をつなぐだけだと、前後の普通の語と地続きになって `\b` が成り立たず
/// 取り逃がすので、途中で切った並びも調べる。
///
/// 並びの数は語数の 2 乗、つなぐ文字数は 3 乗で増えるので、`QUERY_SECRET_SCAN_MAX_CHARS` を超える
/// 入力は調べずに「秘密情報あり」とみなす（記録しない）。MCP の search の query には長さの上限が無く、
/// ラベルを大量に並べた検索語で応答が止まるのを防ぐため。
///
/// Why not 誤検出を減らす: 普通の語どうしがつながってパターンに当たることがある
/// （例: `sk-ant api key rotation policy`・`sk-proj key rotation steps`）。受け入れた制限で、
/// 誤検出は検索語の記録が落ちるだけなので、秘密情報を残さないほうを優先する。
/// 間に別の語を挟んで分けたもの（`ghp_<前半> エラー <後半>`）は拾えない。
///
/// ゼロ幅スペースなどの見えない書式文字は、調べる前に取り除く（トークンの途中に挟んでも
/// 見た目は変わらず、パターンに当たらなくなるため）。
/// Why not ハイフンなどの記号でもつなぐ: 普通の検索語にもよく出るので誤検出が増える。
/// `AKIA1234-5678ABCDEFGH` のように記号を挟んで分けたものは拾えない（受け入れた制限）。
pub fn query_has_secret(query: &str) -> bool {
    if query.chars().count() > QUERY_SECRET_SCAN_MAX_CHARS {
        return true;
    }
    let cleaned: String = query.chars().filter(|c| !is_invisible_format(*c)).collect();
    let query = cleaned.as_str();
    let hit = |s: &str| !find_secrets("query", s).is_empty();
    if hit(query) {
        return true;
    }
    let words: Vec<&str> = query
        .split(|c: char| c.is_whitespace() || c == '[' || c == ']')
        .filter(|w| !w.is_empty())
        .collect();
    (2..=words.len()).any(|n| words.windows(n).any(|w| hit(&w.concat())))
}

/// 見えない書式文字か（ゼロ幅スペース・ゼロ幅接合子・方向制御・BOM・ソフトハイフンなど）。
fn is_invisible_format(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206F}'
            | '\u{FEFF}'
    )
}

/// 検索語を記録してよいか（改行を含むもの・秘密情報らしきもの・長すぎるものは記録しない）。
pub fn loggable_query(query: &str) -> bool {
    query.chars().count() <= QUERY_LOG_MAX_CHARS
        && !query.contains(['\n', '\r'])
        && !query_has_secret(query)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_are_normalized() {
        assert_eq!(normalize_tag(" Ｔａｕｒｉ "), "tauri");
        assert_eq!(normalize_tag("React Native"), "react-native");
        assert_eq!(
            normalize_tags(&["Rust".into(), "rust".into(), " ".into()]),
            vec!["rust"]
        );
    }

    #[test]
    fn finds_tag_variants() {
        let groups = tag_variants([
            "react-native",
            "reactnative",
            "サーバー",
            "サーバ",
            "runbook",
            "runbooks",
            "rust",
        ]);
        assert_eq!(groups.len(), 3);
        let existing = vec!["サーバー".to_string(), "ci-cd".to_string()];
        assert_eq!(variant_of("サーバ", &existing), Some("サーバー"));
        assert_eq!(variant_of("cicd", &existing), Some("ci-cd"));
        assert_eq!(variant_of("サーバー", &existing), None);
        // 短いタグや ss で終わるタグは末尾を落とさない
        assert_eq!(tag_key("css"), "css");
        assert_eq!(tag_key("os"), "os");
    }

    #[test]
    fn summary_rules() {
        assert!(summary_problem("1行の要約").is_none());
        assert!(summary_problem("1行目\n2行目").is_some());
        assert!(summary_problem(&"あ".repeat(81)).is_some());
        assert!(summary_problem(&"あ".repeat(80)).is_none());
    }

    #[test]
    fn invisible_format_chars_do_not_hide_secrets() {
        assert!(query_has_secret("AKIA1234\u{200B}5678ABCDEFGH エラー"));
        assert!(query_has_secret("AKIA1234\u{2060}5678ABCDEFGH"));
        assert!(query_has_secret("\u{FEFF}AKIA12345678ABCDEFGH"));
        assert!(!query_has_secret("決済\u{200B} エラー"));
    }

    #[test]
    fn detects_secrets_but_not_placeholders() {
        let token = format!("ghp_{}", "aB3dE5fG7hJ9kL1mN3pQ5rS7tU9vW1xY3zA5");
        let body = format!("手順\nexport GITHUB_TOKEN={token}\n");
        let hits = find_secrets("body", &body);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].line, Some(2));
        assert!(!hits[0].masked.contains(&token));

        assert!(find_secrets("body", "password: hunter2hunter2").len() == 1);
        assert!(find_secrets("body", "password: <your-password>").is_empty());
        assert!(
            find_secrets(
                "body",
                "token は ghp_XXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXX の形"
            )
            .is_empty()
        );
        assert!(find_secrets("body", "api_key = ${API_KEY}").is_empty());
        assert!(find_secrets("sources", "https://user:s3cretpass@example.com/x").len() == 1);
        assert!(find_secrets("body", "普通の文章です").is_empty());
    }

    #[test]
    fn query_logging_rules() {
        assert!(loggable_query("デプロイ 手順"));
        assert!(!loggable_query(&"あ".repeat(65)));
        assert!(!loggable_query("sk-ant-abcdefghijklmnopqrstuvwxyz012345"));
    }
}
