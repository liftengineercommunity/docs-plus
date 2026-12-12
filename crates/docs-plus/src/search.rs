//! 全文検索と一覧（SPEC 5.2）。docs- は FTS5 と LIKE で探していたが、docs+ はメモリ上の
//! 部分文字列の全走査にした（日本語の分かち書きに左右されず、数百件なら数 ms で済む）。
//!
//! - スコアは タイトル 8 : タグ 4 : summary 2 : 本文 1 の重み付きヒット数（SPEC_DIFF B）。
//! - 複数の語はすべてがどこかに当たること（AND）。
//! - 検索語の中の `[api]` はタグ `api` での絞り込みとして扱う（OPEN_DECISIONS #17）。
//! - 新しい文書ほど少し上げる（最大 1.2 倍。OPEN_DECISIONS #16）。`rank: relevance` では使わない。
//! - `status: archived` の文書は、`include_archived` を付けたときだけ出す（OPEN_DECISIONS #14）。
//! - 全件は数えない。`has_more` と `next_offset` で続きを取る（docs- 由来）。

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::index::{Doc, DocSummary, Index};
use crate::{paths, rules, text};

pub const SEARCH_DEFAULT_LIMIT: usize = 10;
pub const SEARCH_MAX_LIMIT: usize = 50;
pub const LIST_DEFAULT_LIMIT: usize = 50;
pub const LIST_MAX_LIMIT: usize = 200;
/// 抜粋の長さ（1件につき120文字。OPEN_DECISIONS #6）。一致箇所の前に1/3、後ろに2/3を取る
const EXCERPT_CHARS: usize = 120;
/// 検索の応答の上限（バイト）。超えたら件数を減らして has_more にする
const SEARCH_MAX_BYTES: usize = 16 * 1024;
/// 本文のヒット数の上限（長い文書が数だけで上に来ないように）
const BODY_HITS_CAP: usize = 10;
/// 期間の重みの最大の上げ幅と、効き方が半分ほどになるまでの日数
const RECENCY_BOOST: f64 = 0.2;
const RECENCY_DAYS: f64 = 90.0;

const WEIGHT_TITLE: f64 = 8.0;
const WEIGHT_TAG: f64 = 4.0;
const WEIGHT_SUMMARY: f64 = 2.0;
const WEIGHT_BODY: f64 = 1.0;

/// 関連度の並べ方。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Rank {
    /// 関連度に期間の重みを掛ける（既定）
    #[default]
    Default,
    /// 一致の強さだけで並べる（再現性が要るとき・重みの影響を確かめたいとき）
    Relevance,
}

/// 一覧の並べ方。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Sort {
    #[default]
    Path,
    /// 更新が新しい順
    Newest,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Filters {
    /// すべてのタグを含む文書に絞る
    pub tags: Vec<String>,
    /// このフォルダ以下に絞る（例: ops）
    pub folder: Option<String>,
    /// `status: archived` の文書も含める
    pub include_archived: bool,
    pub limit: Option<usize>,
    pub offset: Option<usize>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct SearchParams {
    pub query: String,
    #[serde(flatten)]
    pub filters: Filters,
    pub rank: Rank,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ListParams {
    #[serde(flatten)]
    pub filters: Filters,
    pub sort: Sort,
}

#[derive(Debug, Clone, Serialize)]
pub struct SearchHit {
    #[serde(flatten)]
    pub doc: DocSummary,
    /// 並べるのに使ったスコア（大きいほど上）
    pub score: f64,
    /// 本文の一致箇所（`hit: true` が一致した部分。本文に当たらなければ空）
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub excerpt: Vec<text::Segment>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SearchResult {
    /// 検索語（`[ラベル]` を除いたもの）
    pub query: String,
    /// `[ラベル]` から読み取ったタグ
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    pub offset: usize,
    pub hits: Vec<SearchHit>,
    /// まだ続きがあるか。全件数は数えない
    pub has_more: bool,
    /// 続きを取るときに渡す offset（続きが無ければ None）
    pub next_offset: Option<usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ListResult {
    pub offset: usize,
    pub docs: Vec<DocSummary>,
    pub has_more: bool,
    pub next_offset: Option<usize>,
}

static LABEL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[([^\[\]]+)\]").expect("ラベルのパターン"));

/// 検索語から `[ラベル]` を取り出す。返り値は（残りの検索語, 正規化したタグ）。
pub fn split_labels(query: &str) -> (String, Vec<String>) {
    let q = text::normalize(query);
    let labels: Vec<String> = LABEL.captures_iter(&q).map(|c| c[1].to_string()).collect();
    let rest = LABEL.replace_all(&q, " ").to_string();
    (
        rest.split_whitespace().collect::<Vec<_>>().join(" "),
        rules::normalize_tags(&labels),
    )
}

fn passes(doc: &Doc, f: &Filters, extra_tags: &[String]) -> bool {
    if doc.meta.archived() && !f.include_archived {
        return false;
    }
    let want = rules::normalize_tags(&f.tags);
    if !want
        .iter()
        .chain(extra_tags)
        .all(|t| doc.meta.tags.contains(t))
    {
        return false;
    }
    f.folder
        .as_deref()
        .is_none_or(|folder| paths::in_folder(&doc.path, folder))
}

/// 1語のスコア。どこにも当たらなければ None。
pub(crate) fn term_score(doc: &Doc, term: &str) -> Option<f64> {
    let count = |hay: &str| hay.matches(term).count();
    let title = count(&doc.folded.title);
    let tags = count(&doc.folded.tags);
    let summary = count(&doc.folded.summary);
    let body = count(&doc.folded.body).min(BODY_HITS_CAP);
    let score = title as f64 * WEIGHT_TITLE
        + tags as f64 * WEIGHT_TAG
        + summary as f64 * WEIGHT_SUMMARY
        + body as f64 * WEIGHT_BODY;
    (score > 0.0).then_some(score)
}

/// 期間の重み: 1.0〜1.2。今日更新なら 1.2、90日前でおよそ 1.07、日時が無ければ 1.0。
fn recency(doc: &Doc, now: i64) -> f64 {
    match doc.updated_at {
        Some(t) => {
            let days = ((now - t).max(0) as f64) / 86_400.0;
            1.0 + RECENCY_BOOST * (-days / RECENCY_DAYS).exp()
        }
        None => 1.0,
    }
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// 文書ごとのスコア（AND。当たらない文書は除く）。検索語が無ければ全文書が 0 点で当たる。
pub(crate) fn score_docs<'a>(
    index: &'a Index,
    terms: &[String],
    filters: &Filters,
    labels: &[String],
    rank: Rank,
) -> Vec<(&'a Doc, f64)> {
    let folded: Vec<String> = terms.iter().map(|t| text::fold(t)).collect();
    let now = now_secs();
    let mut scored: Vec<(&Doc, f64)> = index
        .docs
        .iter()
        .filter(|d| passes(d, filters, labels))
        .filter_map(|d| {
            let mut total = 0.0;
            for t in &folded {
                total += term_score(d, t)?;
            }
            if rank == Rank::Default {
                total *= recency(d, now);
            }
            Some((d, total))
        })
        .collect();
    scored.sort_by(|a, b| {
        b.1.total_cmp(&a.1)
            .then(b.0.updated_at.cmp(&a.0.updated_at))
            .then(a.0.path.cmp(&b.0.path))
    });
    scored
}

/// 検索する。
pub fn search(index: &Index, p: &SearchParams) -> SearchResult {
    let (query, labels) = split_labels(&p.query);
    let terms = text::terms(&query);
    let scored = score_docs(index, &terms, &p.filters, &labels, p.rank);

    let limit = p
        .filters
        .limit
        .unwrap_or(SEARCH_DEFAULT_LIMIT)
        .clamp(1, SEARCH_MAX_LIMIT);
    let offset = p.filters.offset.unwrap_or(0);
    let mut hits = Vec::new();
    let mut bytes = 0;
    let mut has_more = false;
    for (i, (doc, score)) in scored.iter().enumerate().skip(offset) {
        if hits.len() >= limit {
            has_more = true;
            break;
        }
        let hit = SearchHit {
            doc: doc.summary(),
            score: (score * 100.0).round() / 100.0,
            excerpt: if terms.is_empty() {
                Vec::new()
            } else {
                text::excerpt(&doc.body, &terms, EXCERPT_CHARS)
            },
        };
        bytes += serde_json::to_vec(&hit).map(|v| v.len()).unwrap_or(0);
        // 応答を小さく保つ（SPEC 5.3）。1件目は必ず返す
        if bytes > SEARCH_MAX_BYTES && !hits.is_empty() {
            has_more = i < scored.len();
            break;
        }
        hits.push(hit);
    }
    SearchResult {
        query,
        labels,
        offset,
        next_offset: has_more.then_some(offset + hits.len()),
        has_more,
        hits,
    }
}

/// 検索語なしの一覧。
pub fn list(index: &Index, p: &ListParams) -> ListResult {
    let mut docs: Vec<&Doc> = index
        .docs
        .iter()
        .filter(|d| passes(d, &p.filters, &[]))
        .collect();
    if p.sort == Sort::Newest {
        docs.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then(a.path.cmp(&b.path)));
    }
    let limit = p
        .filters
        .limit
        .unwrap_or(LIST_DEFAULT_LIMIT)
        .clamp(1, LIST_MAX_LIMIT);
    let offset = p.filters.offset.unwrap_or(0);
    let page: Vec<DocSummary> = docs
        .iter()
        .skip(offset)
        .take(limit)
        .map(|d| d.summary())
        .collect();
    let has_more = docs.len() > offset + page.len();
    ListResult {
        offset,
        next_offset: has_more.then_some(offset + page.len()),
        has_more,
        docs: page,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frontmatter;
    use crate::index::Folded;

    fn mk(path: &str, src: &str, updated_at: Option<i64>) -> Doc {
        let p = frontmatter::parse(src, path);
        Doc {
            path: path.into(),
            blob: "0".repeat(40),
            folded: Folded {
                title: text::fold(&p.meta.title),
                tags: p.meta.tags.join(" "),
                summary: text::fold(&p.meta.summary),
                body: text::fold(&p.body),
            },
            meta: p.meta,
            body: p.body,
            size: src.len(),
            updated_at,
            issues: p.issues,
        }
    }

    fn index(docs: Vec<Doc>) -> Index {
        let mut idx = Index::default();
        for d in docs {
            idx.docs.push(d);
        }
        idx
    }

    fn sample() -> Index {
        index(vec![
            mk(
                "ops/deploy.md",
                "---\ntitle: デプロイ手順\ntags: [ops]\nsummary: 本番へのリリース\n---\nmake deploy で行う",
                Some(1),
            ),
            mk(
                "spec/db.md",
                "---\ntitle: DB 設計\ntags: [db, api]\nsummary: スキーマ\n---\nデプロイ前にマイグレーション",
                Some(2),
            ),
            mk(
                "ops/old.md",
                "---\ntitle: 古いデプロイ\ntags: [ops]\nsummary: 旧手順\nstatus: archived\n---\n",
                Some(3),
            ),
        ])
    }

    fn q(query: &str) -> SearchParams {
        SearchParams {
            query: query.into(),
            ..Default::default()
        }
    }

    #[test]
    fn title_beats_body_and_and_semantics() {
        let idx = sample();
        let r = search(&idx, &q("デプロイ"));
        let paths: Vec<&str> = r.hits.iter().map(|h| h.doc.path.as_str()).collect();
        assert_eq!(paths, vec!["ops/deploy.md", "spec/db.md"]);
        assert!(
            r.hits[1]
                .excerpt
                .iter()
                .any(|s| s.hit && s.text == "デプロイ")
        );

        let r = search(&idx, &q("デプロイ マイグレーション"));
        assert_eq!(r.hits.len(), 1);
        assert_eq!(r.hits[0].doc.path, "spec/db.md");

        // 2文字の語・全角英数も当たる
        assert_eq!(search(&idx, &q("ＤＢ")).hits[0].doc.path, "spec/db.md");
    }

    #[test]
    fn labels_and_filters() {
        let idx = sample();
        let r = search(&idx, &q("デプロイ [API]"));
        assert_eq!(r.labels, vec!["api"]);
        assert_eq!(r.query, "デプロイ");
        assert_eq!(r.hits.len(), 1);
        assert_eq!(r.hits[0].doc.path, "spec/db.md");

        // ラベルだけでも探せる
        assert_eq!(search(&idx, &q("[ops]")).hits.len(), 1);

        let mut p = q("デプロイ");
        p.filters.folder = Some("ops".into());
        assert_eq!(search(&idx, &p).hits.len(), 1);

        p.filters.include_archived = true;
        let r = search(&idx, &p);
        assert_eq!(r.hits.len(), 2);
        assert!(r.hits.iter().any(|h| h.doc.archived));
    }

    #[test]
    fn recency_breaks_ties_unless_relevance() {
        let now = now_secs();
        let body = "---\ntitle: 手順\ntags: [x]\nsummary: s\n---\n";
        let idx = index(vec![
            mk("a.md", body, Some(now - 400 * 86_400)),
            mk("b.md", body, Some(now)),
        ]);
        let r = search(&idx, &q("手順"));
        assert_eq!(r.hits[0].doc.path, "b.md");
        assert!(r.hits[0].score > r.hits[1].score);
        assert!(r.hits[0].score <= 8.0 * 1.2 + 0.01);

        let mut p = q("手順");
        p.rank = Rank::Relevance;
        let r = search(&idx, &p);
        assert_eq!(r.hits[0].score, r.hits[1].score);
    }

    #[test]
    fn paging() {
        let docs = (0..5)
            .map(|i| {
                mk(
                    &format!("d{i}.md"),
                    "---\ntitle: 共通\ntags: [x]\nsummary: s\n---\n",
                    Some(i),
                )
            })
            .collect();
        let idx = index(docs);
        let mut p = q("共通");
        p.filters.limit = Some(2);
        let r = search(&idx, &p);
        assert_eq!(r.hits.len(), 2);
        assert!(r.has_more);
        p.filters.offset = r.next_offset;
        let r2 = search(&idx, &p);
        assert_eq!(r2.offset, 2);
        p.filters.offset = Some(4);
        let r3 = search(&idx, &p);
        assert_eq!(r3.hits.len(), 1);
        assert!(!r3.has_more);
        assert_eq!(r3.next_offset, None);

        let l = list(
            &idx,
            &ListParams {
                filters: Filters {
                    limit: Some(3),
                    ..Default::default()
                },
                sort: Sort::Newest,
            },
        );
        assert_eq!(l.docs[0].path, "d4.md");
        assert!(l.has_more);
        assert_eq!(l.next_offset, Some(3));
    }
}
