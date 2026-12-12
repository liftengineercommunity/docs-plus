//! 検索と get の結びつけ（SEARCH_ANALYTICS 2・3 章）。
//!
//! 直前の search の結果を 1 回分だけ覚え、10 分以内にその結果の文書を get したら
//! 「その検索語から開いた」として記録する。保存する検索語は `[ラベル]` を除いた正規形。

use crate::app::DocsPlus;
use crate::rules::{QUERY_LOG_MAX_CHARS, find_secrets};
use crate::search::{SearchResult, split_labels};
use crate::text::normalize_query;

use super::LINK_WINDOW_MS;

/// 直前の検索の結果。
#[derive(Debug, Clone)]
pub struct LastSearch {
    /// 保存してよい検索語の正規形。ラベルだけ・秘密情報・長すぎは None（結びつけない）。
    pub query: Option<String>,
    pub paths: Vec<String>,
    pub at_ms: i64,
}

/// 検索語を保存用の正規形にする。
///
/// `[ラベル]` を除いた語を `normalize_query` にかける。ラベルだけなら None。
/// 秘密情報は元の語と正規形の両方で調べ（正規形は小文字なので、大文字のパターンを逃す）、
/// 64 文字は正規形で数える。
pub fn query_key(raw: &str) -> Option<String> {
    let (rest, _labels) = split_labels(raw);
    let key = normalize_query(&rest);
    if key.is_empty() || key.chars().count() > QUERY_LOG_MAX_CHARS {
        return None;
    }
    // 改行や [ラベル] で分かれた秘密情報も拾うため、空白とラベルを除いてつないだ形にも検出をかける。
    let joined: String = rest.chars().filter(|c| !c.is_whitespace()).collect();
    let raw_joined: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
    if raw.contains(['\n', '\r'])
        || !find_secrets("query", raw).is_empty()
        || !find_secrets("query", &rest).is_empty()
        || !find_secrets("query", &key).is_empty()
        || !find_secrets("query", &joined).is_empty()
        || !find_secrets("query", &raw_joined).is_empty()
    {
        return None;
    }
    Some(key)
}

impl LastSearch {
    /// `path` がこの検索の結果にあり、検索から 10 分以内（ちょうど 10 分は含む）なら検索語を返す。
    pub fn link(&self, path: &str, now_ms: i64) -> Option<&str> {
        let query = self.query.as_deref()?;
        let elapsed = now_ms.checked_sub(self.at_ms)?;
        if !(0..=LINK_WINDOW_MS).contains(&elapsed) {
            return None;
        }
        self.paths.iter().any(|p| p == path).then_some(query)
    }
}

impl DocsPlus {
    /// search の結果を覚える（前の検索は置き換える）。`[user] analytics = false` なら覚えない。
    pub fn remember_search(&self, raw_query: &str, r: &SearchResult, now_ms: i64) {
        if !self.cfg.analytics {
            return;
        }
        let last = LastSearch {
            query: query_key(raw_query),
            paths: r.hits.iter().map(|h| h.doc.path.clone()).collect(),
            at_ms: now_ms,
        };
        match self.analytics().last_search.lock() {
            Ok(mut slot) => *slot = Some(last),
            Err(_) => tracing::warn!("直前の検索のロックが壊れています"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ls(query: Option<&str>, at_ms: i64) -> LastSearch {
        LastSearch {
            query: query.map(str::to_string),
            paths: vec!["spec/payment-errors.md".into()],
            at_ms,
        }
    }

    #[test]
    fn same_key_for_reordered_and_wide_space() {
        let want = Some("エラー 決済".to_string());
        assert_eq!(query_key("決済 エラー"), want);
        assert_eq!(query_key("エラー　決済"), want);
        assert_eq!(query_key("エラー 決済"), want);
    }

    #[test]
    fn labels_are_removed_and_label_only_is_none() {
        assert_eq!(query_key("[api] 決済 エラー"), Some("エラー 決済".into()));
        assert_eq!(query_key("[api]"), None);
        assert_eq!(query_key("[api] [ops]  "), None);
        assert_eq!(query_key("   "), None);
    }

    #[test]
    fn length_counts_normalized_chars() {
        assert_eq!(
            query_key(&"あ".repeat(64)).map(|k| k.chars().count()),
            Some(64)
        );
        assert_eq!(query_key(&"あ".repeat(65)), None);
        // ラベルは数えない。
        assert!(query_key(&format!("[tag] {}", "あ".repeat(64))).is_some());
    }

    #[test]
    fn secrets_are_never_keys() {
        let gh = format!("ghp_{}", "a1B2".repeat(9));
        assert_eq!(query_key(&gh), None);
        assert_eq!(query_key(&format!("エラー {gh}")), None);
        assert_eq!(query_key("AKIAABCDEFGHIJKLMNOP エラー"), None);
        assert_eq!(query_key("sk-ant-abcdefghijklmnopqrstuvwx"), None);
        // ラベルの中の秘密情報も保存しない。
        assert_eq!(query_key("[AKIAABCDEFGHIJKLMNOP] エラー"), None);
        // 改行・空白・ラベルで分けられた秘密情報も保存しない。
        let half = "a1B2".repeat(4);
        let rest = format!("{}a1B2", "a1B2".repeat(4));
        assert_eq!(query_key(&format!("ghp_{half}\n{rest}")), None);
        assert_eq!(query_key(&format!("ghp_{half} {rest}")), None);
        assert_eq!(query_key(&format!("ghp_{half}[x]{rest}")), None);
        // 普通の複数語は今までどおり保存できる。
        assert_eq!(query_key("決済 エラー"), Some("エラー 決済".into()));
    }

    #[test]
    fn link_window_boundaries() {
        let l = ls(Some("エラー 決済"), 1_000_000);
        let p = "spec/payment-errors.md";
        assert_eq!(l.link(p, 1_000_000 + 3 * 60_000), Some("エラー 決済"));
        assert_eq!(l.link(p, 1_000_000 + LINK_WINDOW_MS), Some("エラー 決済"));
        assert_eq!(l.link(p, 1_000_000 + LINK_WINDOW_MS + 1), None);
        assert_eq!(l.link("other.md", 1_000_000 + 1000), None);
        assert_eq!(l.link(p, 1_000_000 - 1), None);
        assert_eq!(ls(None, 1_000_000).link(p, 1_000_000), None);
    }
}
