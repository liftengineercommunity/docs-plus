//! 検索と get の結びつけ（SEARCH_ANALYTICS 2・3 章）。
//!
//! 直前の search の結果を 1 回分だけ覚え、10 分以内にその結果の文書を get したら
//! 「その検索語から開いた」として記録する。保存する検索語は `[ラベル]` を除いた正規形。

use crate::app::DocsPlus;
use crate::rules::{loggable_query, query_has_secret};
use crate::search::{Rank, SearchParams, SearchResult, split_labels};
use crate::text::normalize_query;

use super::LINK_WINDOW_MS;

/// 直前の検索の結果。
#[derive(Debug, Clone)]
pub struct LastSearch {
    /// 保存してよい検索語の正規形。ラベルだけ・秘密情報・長すぎは None（結びつけない）。
    pub query: Option<String>,
    /// 検索の条件。ページ送りの続きかを見分ける
    pub scope: SearchScope,
    /// 結果の文書と、それを返した search の時刻。ページ送りで足しても、
    /// 前のページの文書の時刻は延ばさない（10 分はページごとに数える）。
    pub paths: Vec<(String, i64)>,
}

/// ページ送りの続きかを見分けるための、検索の条件（元の検索語・絞り込み・並べ方。offset は除く）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchScope {
    pub query: String,
    pub tags: Vec<String>,
    pub folder: Option<String>,
    pub include_archived: bool,
    pub limit: Option<usize>,
    pub rank: Rank,
}

/// 検索語を保存用の正規形にする。
///
/// `[ラベル]` を除いた語を `normalize_query` にかける。ラベルだけなら None。
/// 記録してよいかの判定は `loggable_query` に任せる（上限の 64 文字は、ラベルを除いた語を
/// 重複を除く前の形で数える）。ラベルの中の秘密情報も拾うため、元の語も調べる。
/// 元の語は `split_labels` と同じく NFKC にしてから調べる（全角の `［ ］` で分けた秘密情報も、
/// ラベルとして除かれる前につなげて拾うため）。
/// ラベルを除いた語のほうは、`[x]` で分けた秘密情報が `loggable_query` の中でつながる。
pub fn query_key(raw: &str) -> Option<String> {
    let (rest, _labels) = split_labels(raw);
    if !loggable_query(&rest)
        || raw.contains(['\n', '\r'])
        || query_has_secret(&crate::text::normalize(raw))
    {
        return None;
    }
    let key = normalize_query(&rest);
    (!key.is_empty()).then_some(key)
}

impl LastSearch {
    /// `path` がこの検索の結果にあり、その文書を返した search から 10 分以内（ちょうど 10 分は含む）なら
    /// 検索語を返す。
    pub fn link(&self, path: &str, now_ms: i64) -> Option<&str> {
        let query = self.query.as_deref()?;
        let (_, at_ms) = self.paths.iter().find(|(p, _)| p == path)?;
        let elapsed = now_ms.checked_sub(*at_ms)?;
        (0..=LINK_WINDOW_MS).contains(&elapsed).then_some(query)
    }
}

impl DocsPlus {
    /// search の結果を覚える。`[user] analytics = false` なら覚えない。
    ///
    /// 前の検索は置き換える。ただし、条件が同じで offset だけ違う search（ページ送りの続き）なら、
    /// 前のページの結果を残したまま足し込む（前のページの文書を get しても結びつくように）。
    /// 足し込んでも前のページの文書の時刻は変えないので、10 分を過ぎたページの文書は結びつかない。
    pub fn remember_search(&self, p: &SearchParams, r: &SearchResult, now_ms: i64) {
        if !self.cfg.analytics {
            return;
        }
        let f = &p.filters;
        let scope = SearchScope {
            query: p.query.clone(),
            tags: f.tags.clone(),
            folder: f.folder.clone(),
            include_archived: f.include_archived,
            limit: f.limit,
            rank: p.rank,
        };
        let paths = r.hits.iter().map(|h| (h.doc.path.clone(), now_ms));
        match self.analytics().last_search.lock() {
            Ok(mut slot) => match slot.as_mut() {
                Some(last) if r.offset > 0 && last.scope == scope => {
                    for (path, at_ms) in paths {
                        // 同じ文書をまた返したなら、今の search で見せたものとして時刻を新しくする。
                        match last.paths.iter_mut().find(|(p, _)| *p == path) {
                            Some(entry) => entry.1 = at_ms,
                            None => last.paths.push((path, at_ms)),
                        }
                    }
                }
                _ => {
                    *slot = Some(LastSearch {
                        query: query_key(&p.query),
                        scope,
                        paths: paths.collect(),
                    })
                }
            },
            Err(_) => tracing::warn!("直前の検索のロックが壊れています"),
        }
    }

    /// 覚えている直前の検索を消す。search が失敗したときに呼ぶ
    /// （失敗した検索の後に、その前の検索の結果と誤って結びつかないように）。
    pub fn forget_search(&self) {
        match self.analytics().last_search.lock() {
            Ok(mut slot) => *slot = None,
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
            scope: SearchScope::default(),
            paths: vec![("spec/payment-errors.md".into(), at_ms)],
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
    fn length_counts_words_without_labels_before_dedup() {
        assert_eq!(
            query_key(&"あ".repeat(64)).map(|k| k.chars().count()),
            Some(64)
        );
        assert_eq!(query_key(&"あ".repeat(65)), None);
        // ラベルは数えない。
        assert!(query_key(&format!("[tag] {}", "あ".repeat(64))).is_some());
        // 重複を除く前の語で数える（重複を除くと 64 文字に収まる長い文章も通さない）。
        let sentence =
            "the payment error happens when the user retries the payment after the timeout";
        assert!(normalize_query(sentence).chars().count() <= 64);
        assert_eq!(query_key(sentence), None);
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
        // 全角の［ ］で分けても保存しない（NFKC でラベルになって除かれる）。
        assert_eq!(query_key(&format!("ghp_{half}［{rest}］")), None);
        assert_eq!(query_key(&format!("ghp_{half}［x］{rest}")), None);
        // ゼロ幅スペースを挟んでも保存しない。
        assert_eq!(query_key("AKIA1234\u{200B}5678ABCDEFGH エラー"), None);
        // 分けたトークンの前後に別の語があっても保存しない。
        assert_eq!(query_key(&format!("エラー ghp_{half} {rest}")), None);
        assert_eq!(query_key(&format!("ghp_{half} {rest} エラー")), None);
        assert_eq!(query_key(&format!("{rest} ghp_{half} {rest} エラー")), None);
        // 4 つ以上に分けても保存しない。
        let quarter = "a1B2a1B2a";
        let four = format!("ghp_{quarter} {quarter} {quarter} {quarter}");
        assert_eq!(query_key(&four), None);
        assert_eq!(query_key(&format!("エラー {four} 決済")), None);
        // 普通の複数語は今までどおり保存できる。
        assert_eq!(query_key("決済 エラー"), Some("エラー 決済".into()));
    }

    #[test]
    fn many_labels_return_quickly() {
        // 長い元の語は秘密情報を調べきれないので、記録しない（応答を止めない）。
        let q = format!("決済 {}", "[a] ".repeat(2000));
        let start = std::time::Instant::now();
        assert_eq!(query_key(&q), None);
        assert!(start.elapsed() < std::time::Duration::from_secs(1));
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
