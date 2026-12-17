//! 全文検索と一覧（SPEC 5.2）。docs- は FTS5 と LIKE で探していたが、docs+ はメモリ上の
//! 部分文字列の全走査にした（日本語の分かち書きに左右されず、数百件なら数 ms で済む）。
//!
//! - スコアは タイトル 8 : タグ 4 : summary 2 : 本文 1 の重み付きヒット数（SPEC_DIFF B）。
//! - 複数の語はすべてがどこかに当たること（AND）。
//! - 検索語の中の `[api]` はタグ `api` での絞り込みとして扱う（OPEN_DECISIONS #17）。
//! - 新しい文書ほど少し上げる（最大 1.2 倍。OPEN_DECISIONS #16）。`rank: relevance` では使わない。
//! - 行動の記録があれば（`search_with`）、新しさと行動の倍率を合わせて最大 2.0 倍まで掛ける
//!   （`関連度 × min(2.0, 新しさ × 行動)`。`rank: relevance` では掛けない）。
//! - `status: archived` の文書は、`include_archived` を付けたときだけ出す（OPEN_DECISIONS #14）。
//! - 全件は数えない。`has_more` と `next_offset` で続きを取る（docs- 由来）。

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::analytics::link::query_key;
use crate::analytics::signals::{HitSignals, Signals, behavior_boost, combined_boost};
use crate::index::{Doc, DocSummary, Index};
use crate::{paths, rules, text};

pub const SEARCH_DEFAULT_LIMIT: usize = 10;
pub const SEARCH_MAX_LIMIT: usize = 50;
pub const LIST_DEFAULT_LIMIT: usize = 50;
pub const LIST_MAX_LIMIT: usize = 200;
/// 抜粋の長さ（1件につき120文字。OPEN_DECISIONS #6）。一致箇所の前に1/3、後ろに2/3を取る
const EXCERPT_CHARS: usize = 120;
/// 別枠（この語で探した人が開いた文書）に出す最大件数と、出す条件の人日（SEARCH_ANALYTICS 6.3）
const ALSO_OPENED_MAX: usize = 3;
const ALSO_OPENED_MIN_PERSON_DAYS: f64 = 2.0;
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
    /// 順位に使った行動の値（既定の順位で、行動の記録を使ったときだけ。0 でも付ける）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signals: Option<HitSignals>,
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
    /// AND では当たらないが、同じ検索語で 2 人日以上開かれた文書（最大 3 件。SEARCH_ANALYTICS 6.3）。
    /// 通常の結果には混ぜない。既定の順位で、最初のページ（offset 0）のときだけ付ける
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub also_opened: Vec<AlsoOpened>,
}

/// 別枠の 1 件。応答を小さく保つため概要だけにし、本文や抜粋は付けない
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct AlsoOpened {
    pub path: String,
    pub title: String,
    pub summary: String,
    /// 今回の検索語をすべて含む過去の検索から、この文書を開いた人日
    pub query_opens: f64,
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

/// 行動の倍率の入力（記録の表と、今回の検索語の正規形ごとの Q）。
struct Behavior<'a> {
    signals: &'a Signals,
    /// 文書ごとの Q（検索語が保存できない形なら空）
    query_opens: std::collections::HashMap<String, f64>,
}

/// 文書ごとのスコア（AND。当たらない文書は除く）。検索語が無ければ全文書が 0 点で当たる。
fn score_docs<'a>(
    index: &'a Index,
    terms: &[String],
    filters: &Filters,
    labels: &[String],
    rank: Rank,
    now: i64,
    behavior: Option<&Behavior>,
) -> Vec<(&'a Doc, f64, Option<HitSignals>)> {
    let folded: Vec<String> = terms.iter().map(|t| text::fold(t)).collect();
    let mut scored: Vec<(&Doc, f64, Option<HitSignals>)> = index
        .docs
        .iter()
        .filter(|d| passes(d, filters, labels))
        .filter_map(|d| {
            let mut total = 0.0;
            for t in &folded {
                total += term_score(d, t)?;
            }
            let mut sig = None;
            if rank == Rank::Default {
                match behavior {
                    Some(b) => {
                        let hs = HitSignals {
                            query_opens: b.query_opens.get(&d.path).copied().unwrap_or(0.0),
                            reads_30d: b.signals.reads_30d(&d.path),
                        };
                        let beh = behavior_boost(hs.query_opens, hs.reads_30d);
                        total *= combined_boost(recency(d, now), beh);
                        sig = Some(hs);
                    }
                    None => total *= recency(d, now),
                }
            }
            Some((d, total, sig))
        })
        .collect();
    scored.sort_by(|a, b| {
        b.1.total_cmp(&a.1)
            .then(b.0.updated_at.cmp(&a.0.updated_at))
            .then(a.0.path.cmp(&b.0.path))
    });
    scored
}

/// 検索する（行動の記録は使わない）。
pub fn search(index: &Index, p: &SearchParams) -> SearchResult {
    search_inner(index, p, None, now_secs())
}

/// 行動の記録（`signals`）を順位に使って検索する。`now_secs` は UNIX 秒。
/// 既定の順位では `関連度 × min(2.0, 新しさ × 行動)` とし、各ヒットに `signals` を付ける。
/// `rank: relevance` では掛けず、`signals` も付けない。ヒット条件（AND）は変わらない。
pub fn search_with(
    index: &Index,
    p: &SearchParams,
    signals: &Signals,
    now_secs: i64,
) -> SearchResult {
    search_inner(index, p, Some(signals), now_secs)
}

fn search_inner(
    index: &Index,
    p: &SearchParams,
    signals: Option<&Signals>,
    now: i64,
) -> SearchResult {
    let (query, labels) = split_labels(&p.query);
    let terms = text::terms(&query);
    let behavior = signals.map(|signals| Behavior {
        signals,
        query_opens: query_key(&p.query)
            .map(|k| signals.query_opens_for(&k))
            .unwrap_or_default(),
    });
    let scored = score_docs(
        index,
        &terms,
        &p.filters,
        &labels,
        p.rank,
        now,
        behavior.as_ref(),
    );

    let limit = p
        .filters
        .limit
        .unwrap_or(SEARCH_DEFAULT_LIMIT)
        .clamp(1, SEARCH_MAX_LIMIT);
    let offset = p.filters.offset.unwrap_or(0);
    let mut hits = Vec::new();
    let mut bytes = 0;
    let mut has_more = false;
    for (i, (doc, score, sig)) in scored.iter().enumerate().skip(offset) {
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
            signals: *sig,
        };
        bytes += serde_json::to_vec(&hit).map(|v| v.len()).unwrap_or(0);
        // 応答を小さく保つ（SPEC 5.3）。1件目は必ず返す
        if bytes > SEARCH_MAX_BYTES && !hits.is_empty() {
            has_more = i < scored.len();
            break;
        }
        hits.push(hit);
    }
    let also_opened = match &behavior {
        Some(b) if offset == 0 && p.rank == Rank::Default => {
            also_opened(index, &scored, &b.query_opens, &p.filters, &labels)
        }
        _ => Vec::new(),
    };
    SearchResult {
        query,
        labels,
        offset,
        next_offset: has_more.then_some(offset + hits.len()),
        has_more,
        hits,
        also_opened,
    }
}

/// 別枠の文書を選ぶ。絞り込みは通常の結果と同じにし、AND で当たった文書は除く。
/// 人日の多い順（同じならパス順）に最大 3 件。
fn also_opened(
    index: &Index,
    scored: &[(&Doc, f64, Option<HitSignals>)],
    query_opens: &std::collections::HashMap<String, f64>,
    filters: &Filters,
    labels: &[String],
) -> Vec<AlsoOpened> {
    let hit: std::collections::HashSet<&str> =
        scored.iter().map(|(doc, _, _)| doc.path.as_str()).collect();
    let mut picked: Vec<(&Doc, f64)> = index
        .docs
        .iter()
        .filter(|doc| !hit.contains(doc.path.as_str()) && passes(doc, filters, labels))
        .filter_map(|doc| {
            let opens = *query_opens.get(&doc.path)?;
            (opens >= ALSO_OPENED_MIN_PERSON_DAYS).then_some((doc, opens))
        })
        .collect();
    picked.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.path.cmp(&b.0.path)));
    picked
        .into_iter()
        .take(ALSO_OPENED_MAX)
        .map(|(doc, opens)| AlsoOpened {
            path: doc.path.clone(),
            title: doc.meta.title.clone(),
            summary: doc.meta.summary.clone(),
            query_opens: opens,
        })
        .collect()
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

    const NOW: i64 = 1_800_000_000;

    /// 今日から `ago` 日前に、`actor` が `query` の検索から `path` を開いた記録。
    fn signals_of(items: &[(i64, crate::analytics::Actor, &str, &str)]) -> Signals {
        use crate::analytics::Event;
        use crate::analytics::day::day_key;
        use crate::analytics::log::UserLog;
        let today = NOW / 86_400;
        let mut log = UserLog::new("u");
        for (ago, actor, query, path) in items {
            let day = day_key(today - ago);
            log.add(
                &day,
                *actor,
                &Event::SearchOpen {
                    query: (*query).into(),
                    path: (*path).into(),
                },
            );
        }
        Signals::build(&[("u".into(), log)], today)
    }

    fn doc_with(path: &str, title: &str, body: &str, updated: i64) -> Doc {
        mk(
            path,
            &format!("---\ntitle: {title}\ntags: [x]\nsummary: s\n---\n{body}"),
            Some(updated),
        )
    }

    fn paths(r: &SearchResult) -> Vec<&str> {
        r.hits.iter().map(|h| h.doc.path.as_str()).collect()
    }

    #[test]
    fn chosen_doc_overtakes_with_signals_and_shows_them() {
        use crate::analytics::Actor;
        // x（本文 8 回）が y（本文 7 回）より上。y を開いた記録があれば y が上がる。
        let idx = index(vec![
            doc_with("x.md", "A", &"デプロイ ".repeat(8), NOW),
            doc_with("y.md", "B", &"デプロイ ".repeat(7), NOW),
        ]);
        let p = q("デプロイ");
        assert_eq!(
            paths(&search_with(&idx, &p, &Signals::default(), NOW)),
            ["x.md", "y.md"]
        );

        let s = signals_of(&[(1, Actor::Human, "デプロイ", "y.md")]);
        let r = search_with(&idx, &p, &s, NOW);
        assert_eq!(paths(&r), ["y.md", "x.md"]);
        assert_eq!(
            r.hits[0].signals,
            Some(HitSignals {
                query_opens: 1.0,
                reads_30d: 1.0
            })
        );
        // 記録の無い文書にも 0 で付く。
        assert_eq!(r.hits[1].signals, Some(HitSignals::default()));
        let json = serde_json::to_value(&r.hits[0]).unwrap();
        assert_eq!(json["signals"]["reads_30d"], 1.0);
        assert_eq!(json["signals"]["query_opens"], 1.0);
    }

    #[test]
    fn popularity_cannot_beat_title_match() {
        use crate::analytics::Actor;
        // p はタイトルに当たる（記録なし）。q は本文に 1 回だけ。今日更新で 30 人日開かれている。
        let idx = index(vec![
            doc_with("p.md", "デプロイ", "", NOW - 30 * 86_400),
            doc_with("q.md", "別", "デプロイ", NOW),
        ]);
        let items: Vec<(i64, Actor, &str, &str)> = (0..30)
            .map(|ago| (ago, Actor::Human, "デプロイ", "q.md"))
            .collect();
        let s = signals_of(&items);
        let r = search_with(&idx, &q("デプロイ"), &s, NOW);
        assert_eq!(paths(&r), ["p.md", "q.md"]);
        // q の倍率は 2.0 以下（本文 1 回 = 関連度 1.0）。
        assert!(r.hits[1].score <= 2.0 + 1e-9, "{}", r.hits[1].score);
        assert!(r.hits[1].score > 1.9);
    }

    #[test]
    fn non_matching_doc_stays_out_even_with_records() {
        use crate::analytics::Actor;
        let idx = index(vec![
            doc_with("a.md", "デプロイ", "", NOW),
            doc_with("b.md", "無関係", "なし", NOW),
        ]);
        let s = signals_of(&[(0, Actor::Human, "デプロイ", "b.md")]);
        let r = search_with(&idx, &q("デプロイ"), &s, NOW);
        assert_eq!(paths(&r), ["a.md"]);
        let r = search_with(&idx, &q("デプロイ 無関係"), &s, NOW);
        assert!(r.hits.is_empty());
    }

    #[test]
    fn also_opened_lists_docs_opened_with_the_query_but_not_matching() {
        use crate::analytics::Actor;
        let idx = index(vec![
            doc_with("hit.md", "デプロイ", "", NOW),
            doc_with("release.md", "リリース手順", "なし", NOW),
            doc_with("once.md", "一度だけ", "なし", NOW),
        ]);
        // release.md は 2 人日（別の日）、once.md は 1 人日、hit.md は当たるので別枠に出さない。
        let s = signals_of(&[
            (0, Actor::Human, "デプロイ", "release.md"),
            (1, Actor::Human, "デプロイ", "release.md"),
            (0, Actor::Human, "デプロイ", "once.md"),
            (0, Actor::Human, "デプロイ", "hit.md"),
            (1, Actor::Human, "デプロイ", "hit.md"),
            // 「本番反映」はどの文書のタイトル・タグ・要約・本文にも無い。
            (0, Actor::Human, "本番反映", "release.md"),
            (1, Actor::Human, "本番反映", "release.md"),
        ]);
        let r = search_with(&idx, &q("デプロイ"), &s, NOW);
        assert_eq!(paths(&r), ["hit.md"]);
        assert_eq!(
            r.also_opened,
            [AlsoOpened {
                path: "release.md".into(),
                title: "リリース手順".into(),
                summary: "s".into(),
                query_opens: 2.0,
            }]
        );
        // 0 件の検索でも出せる。
        let r = search_with(&idx, &q("本番反映"), &s, NOW);
        assert!(r.hits.is_empty());
        assert_eq!(
            r.also_opened,
            [AlsoOpened {
                path: "release.md".into(),
                title: "リリース手順".into(),
                summary: "s".into(),
                query_opens: 2.0,
            }]
        );
        // 過去の検索語が今回の語をすべて含まなければ、0 件でも別枠は空。
        let r = search_with(&idx, &q("デプロイ 無関係な語"), &s, NOW);
        assert!(r.hits.is_empty());
        assert!(
            r.also_opened.is_empty(),
            "検索語をすべて含む過去の検索だけを数える"
        );
        // 続きのページ・関連度だけの順位・記録なしでは付けない。
        let mut page2 = q("デプロイ");
        page2.filters.offset = Some(1);
        assert!(search_with(&idx, &page2, &s, NOW).also_opened.is_empty());
        let mut relevance = q("デプロイ");
        relevance.rank = Rank::Relevance;
        assert!(
            search_with(&idx, &relevance, &s, NOW)
                .also_opened
                .is_empty()
        );
        assert!(search(&idx, &q("デプロイ")).also_opened.is_empty());
        let json = serde_json::to_value(search(&idx, &q("デプロイ"))).unwrap();
        assert!(json.get("also_opened").is_none());
    }

    #[test]
    fn relevance_ignores_signals() {
        use crate::analytics::Actor;
        let idx = index(vec![
            doc_with("x.md", "A", &"デプロイ ".repeat(8), NOW),
            doc_with("y.md", "B", &"デプロイ ".repeat(7), NOW),
        ]);
        let s = signals_of(&[(0, Actor::Human, "デプロイ", "y.md")]);
        let mut p = q("デプロイ");
        p.rank = Rank::Relevance;
        let r = search_with(&idx, &p, &s, NOW);
        assert_eq!(paths(&r), ["x.md", "y.md"]);
        assert_eq!(r.hits[0].score, 8.0);
        assert_eq!(r.hits[1].score, 7.0);
        assert!(r.hits.iter().all(|h| h.signals.is_none()));
        let json = serde_json::to_value(&r.hits[0]).unwrap();
        assert!(json.get("signals").is_none());
    }

    #[test]
    fn empty_signals_keep_scores_and_search_has_none() {
        let idx = sample();
        let plain = search(&idx, &q("デプロイ"));
        assert!(plain.hits.iter().all(|h| h.signals.is_none()));
        let with = search_with(&idx, &q("デプロイ"), &Signals::default(), now_secs());
        assert_eq!(paths(&plain), paths(&with));
        for (a, b) in plain.hits.iter().zip(&with.hits) {
            assert_eq!(a.score, b.score);
        }
    }

    #[test]
    fn labels_are_ignored_when_matching_q() {
        use crate::analytics::Actor;
        let idx = index(vec![doc_with("a.md", "デプロイ", "", NOW)]);
        let s = signals_of(&[(0, Actor::Human, "デプロイ", "a.md")]);
        // ラベルは除いて比べるので、Q は効く。
        let r = search_with(&idx, &q("デプロイ [x]"), &s, NOW);
        assert_eq!(r.hits[0].signals.unwrap().query_opens, 1.0);
        // ラベルだけなら検索語が無く Q は 0。R は signals に出る（0 点なので並びには効かない）。
        let r = search_with(&idx, &q("[x]"), &s, NOW);
        assert_eq!(r.hits[0].signals.unwrap().query_opens, 0.0);
        assert_eq!(r.hits[0].signals.unwrap().reads_30d, 1.0);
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
